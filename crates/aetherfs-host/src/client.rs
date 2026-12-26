use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::protocol::{ENV_HOST_SOCK, ENV_HOST_TOKEN, HostRequest, HostResponse, MAX_REQUEST_BYTES};
use crate::{HostError, WorkspaceContext};

#[derive(Debug, Clone)]
pub struct HostClient {
    pub sock_path: PathBuf,
    pub token: String,
}

impl HostClient {
    pub fn new(sock_path: impl Into<PathBuf>, token: impl Into<String>) -> Self {
        Self {
            sock_path: sock_path.into(),
            token: token.into(),
        }
    }

    pub fn from_env() -> Option<Self> {
        let sock = env::var_os(ENV_HOST_SOCK).filter(|s| !s.is_empty())?;
        let token = env::var(ENV_HOST_TOKEN).ok().filter(|s| !s.is_empty())?;
        Some(Self {
            sock_path: PathBuf::from(sock),
            token,
        })
    }

    pub fn call(&self, op: &str, params: Value) -> Result<HostResponse, HostError> {
        self.call_with_ws(op, params, None)
    }

    pub fn call_for_ws(
        &self,
        op: &str,
        mut params: Value,
        ws_id: Option<&str>,
    ) -> Result<HostResponse, HostError> {
        if let Some(ws) = ws_id {
            if !params.is_object() {
                params = json!({});
            }
            params["ws_id"] = Value::String(ws.to_string());
        }
        self.call(op, params)
    }

    pub fn call_with_ws(
        &self,
        op: &str,
        params: Value,
        ws_id: Option<&str>,
    ) -> Result<HostResponse, HostError> {
        let mut params = if params.is_null() { json!({}) } else { params };
        if let Some(ws) = ws_id {
            if !params.is_object() {
                params = json!({});
            }
            params["ws_id"] = Value::String(ws.to_string());
        }
        let req = HostRequest {
            token: self.token.clone(),
            op: op.to_string(),
            params,
        };
        let mut wire = serde_json::to_vec(&req)?;
        if wire.len() > MAX_REQUEST_BYTES {
            return Err(HostError::Usage(format!(
                "host request exceeds {} byte limit",
                MAX_REQUEST_BYTES
            )));
        }
        wire.push(b'\n');

        let stream = connect_path(&self.sock_path)?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let mut reader_stream = stream.try_clone()?;
        let mut writer = stream;
        writer.write_all(&wire)?;
        writer.flush()?;

        let mut line = Vec::new();
        let mut reader = BufReader::new(&mut reader_stream).take((MAX_REQUEST_BYTES + 1) as u64);
        reader.read_until(b'\n', &mut line)?;
        if line.len() > MAX_REQUEST_BYTES {
            return Err(HostError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "host response exceeded 1 MiB limit",
            )));
        }
        if line.is_empty() {
            return Err(HostError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "host closed connection without response",
            )));
        }
        Ok(serde_json::from_slice(&line)?)
    }

    pub fn context(&self) -> Result<WorkspaceContext, HostError> {
        let resp = self.call("context", json!({}))?;
        if !resp.ok {
            let payload = resp.error.ok_or_else(|| HostError::Remote {
                code: "HOST_ERROR".to_string(),
                category: "operational".to_string(),
                message: "host request failed without error payload".to_string(),
                exit_code: resp.exit_code,
                recovery: None,
                next_command: None,
            })?;
            return Err(HostError::from_payload(resp.exit_code, &payload));
        }
        Ok(serde_json::from_value(resp.data.unwrap_or(Value::Null))?)
    }
}

pub(crate) fn connect_path(path: &Path) -> std::io::Result<UnixStream> {
    UnixStream::connect(path)
}
