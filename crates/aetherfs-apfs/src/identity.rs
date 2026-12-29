//! Cross-mount identity for objects retained in an AFS home. Never use the
//! current device number as a persistent volume identifier.
use crate::ApfsError;
use std::fs::{File, Metadata, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::UNIX_EPOCH;

#[derive(Clone, Copy, Debug)]
pub struct FileIdentity {
    volume: [u8; 16],
    device: u64, // Only used when interpreting the old decimal triple.
    inode: u64,
    birth: u128,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdentityMatch {
    Current,
    Legacy,
    DeviceChanged,
    VolumeChanged,
    Replaced,
}

impl IdentityMatch {
    pub fn trusted(self) -> bool {
        matches!(self, Self::Current | Self::Legacy)
    }
}

// Darwin returns the byte count, attribute_set_t, then uuid_t. All fields
// have at most four-byte alignment. A successful call may omit attributes.
#[repr(C)]
#[derive(Default)]
struct VolumeReply {
    length: u32,
    common: u32,
    volume: u32,
    directory: u32,
    file: u32,
    fork: u32,
    uuid: [u8; 16],
}

impl VolumeReply {
    fn checked_uuid(&self) -> Result<[u8; 16], ApfsError> {
        if self.length as usize != size_of::<Self>()
            || self.volume & libc::ATTR_VOL_UUID == 0
            || self.uuid == [0; 16]
        {
            return Err(ApfsError::NotSupported(
                "Missing or invalid volume UUID".into(),
            ));
        }
        Ok(self.uuid)
    }
}

fn volume_uuid(file: &File, path: &Path) -> Result<[u8; 16], ApfsError> {
    let mut attr = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS,
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut reply = VolumeReply::default();
    // SAFETY: the descriptor and both initialized, correctly aligned buffers
    // remain live for the duration of the call. The kernel receives the exact
    // capacity of reply and does not retain the pointers.
    let rc = unsafe {
        libc::fgetattrlist(
            file.as_raw_fd(),
            (&raw mut attr).cast(),
            (&raw mut reply).cast(),
            size_of::<VolumeReply>(),
            0,
        )
    };
    if rc != 0 {
        return Err(ApfsError::io_with_context(
            path,
            "fgetattrlist(ATTR_VOL_UUID)",
            std::io::Error::last_os_error(),
        ));
    }
    reply.checked_uuid()
}

impl FileIdentity {
    /// Read the volume and the object identity from one descriptor. Recheck
    /// the caller's lstat so that a rename cannot pair a different file with
    /// the already inspected permissions or type.
    pub fn read(path: &Path, expected: &Metadata) -> Result<Self, ApfsError> {
        if !expected.is_dir() && !expected.is_file() {
            return Err(ApfsError::InvalidPath(
                path.into(),
                "expected file or directory".into(),
            ));
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|e| ApfsError::io(path, e))?;
        let m = file.metadata().map_err(|e| ApfsError::io(path, e))?;
        let created = m.created().map_err(|e| ApfsError::io(path, e))?;
        if m.dev() != expected.dev()
            || m.ino() != expected.ino()
            || m.mode() != expected.mode()
            || Some(created) != expected.created().ok()
        {
            return Err(ApfsError::InvalidPath(
                path.into(),
                "object changed during identity check".into(),
            ));
        }
        let birth = created
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ApfsError::InvalidPath(path.into(), "invalid creation time".into()))?
            .as_nanos();
        Ok(Self {
            volume: volume_uuid(&file, path)?,
            device: m.dev(),
            inode: m.ino(),
            birth,
        })
    }

    pub fn key(self) -> String {
        format!(
            "apfs1:{:032x}:{}:{}",
            u128::from_be_bytes(self.volume),
            self.inode,
            self.birth
        )
    }

    pub fn compare(self, stored: &str) -> IdentityMatch {
        if stored == self.key() {
            return IdentityMatch::Current;
        }
        let suffix = format!(":{}:{}", self.inode, self.birth);
        let Some(volume) = stored.strip_suffix(&suffix) else {
            return IdentityMatch::Replaced;
        };
        if let Some(uuid) = volume.strip_prefix("apfs1:")
            && uuid.len() == 32
            && uuid.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return IdentityMatch::VolumeChanged;
        }
        // A different legacy device is evidence for a review, never a match.
        if let Ok(dev) = volume.parse::<u64>()
            && dev.to_string() == volume
        {
            if dev == self.device {
                IdentityMatch::Legacy
            } else {
                IdentityMatch::DeviceChanged
            }
        } else {
            IdentityMatch::Replaced
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn identity_survives_renumbering_but_not_cloning_or_another_volume() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("asset");
        fs::write(&p, b"content").unwrap();
        let read = |p: &Path| FileIdentity::read(p, &p.symlink_metadata().unwrap()).unwrap();
        let id = read(&p);
        assert_eq!(id.volume, read(t.path()).volume);
        let saved = id.key();
        let legacy = format!("{}:{}:{}", id.device, id.inode, id.birth);
        assert_eq!(id.compare(&legacy), IdentityMatch::Legacy);
        let mut other = id;
        other.device += 3;
        assert_eq!(other.compare(&saved), IdentityMatch::Current);
        assert_eq!(other.compare(&legacy), IdentityMatch::DeviceChanged);
        other.volume[0] ^= 1;
        assert_eq!(other.compare(&saved), IdentityMatch::VolumeChanged);
        assert!(!other.compare(&saved).trusted());
        assert!(!id.compare("0:malformed").trusted());
        let copy = t.path().join("clone");
        crate::clone_path(&p, &copy).unwrap();
        assert_eq!(read(&copy).compare(&saved), IdentityMatch::Replaced);
        assert!(FileIdentity::read(&copy, &p.metadata().unwrap()).is_err());
        let renamed = t.path().join("renamed");
        fs::rename(&p, &renamed).unwrap();
        assert_eq!(read(&renamed).key(), saved);
        std::os::unix::fs::symlink(&renamed, &p).unwrap();
        assert!(FileIdentity::read(&p, &renamed.metadata().unwrap()).is_err());
    }

    #[test]
    fn identity_rejects_missing_uuid_bit_truncation_and_nil_uuid() {
        let mut reply = VolumeReply {
            length: 40,
            volume: libc::ATTR_VOL_UUID,
            ..Default::default()
        };
        assert!(reply.checked_uuid().is_err());
        reply.uuid = [1; 16];
        assert!(reply.checked_uuid().is_ok());
        reply.volume = 0;
        assert!(reply.checked_uuid().is_err());
        reply.volume = libc::ATTR_VOL_UUID;
        reply.length -= 1;
        assert!(reply.checked_uuid().is_err());
    }
}
