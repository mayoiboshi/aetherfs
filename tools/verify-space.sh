#!/bin/bash
# macOS only. The filler is capped and written exclusively to a new disposable volume.
set -euo pipefail
afs="$(cd -P "$(dirname "$1")" && pwd -P)/$(basename "$1")"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/afs-space.XXXXXXXX")"
mnt="$tmp/volume"
mounted=0
cleanup() {
    if [[ "$mounted" == 1 ]]; then
        hdiutil detach -quiet "$mnt" || { echo "Detach $mnt before cleanup" >&2; return 1; }
    fi
    rm -rf -- "$tmp"
}
trap cleanup EXIT
mkdir "$mnt"
hdiutil create -quiet -size 96m -fs APFS -volname AFS-RC-TEST -type SPARSE "$tmp/test"
hdiutil attach -quiet -nobrowse -owners on -mountpoint "$mnt" "$tmp/test.sparseimage"
mounted=1
[[ "$(stat -f %d "$mnt")" != "$(stat -f %d "$tmp")" ]]
export AETHERFS_HOME="$mnt/home"
# The source stays on the host APFS volume. Import must also work on another device.
mkdir -p "$tmp/sample/data"
printf 'external source' > "$tmp/sample/data/content"
ln -s data/content "$tmp/sample/link"
project="$("$afs" project create sample --no-default-ws --json | /usr/bin/plutil -extract project.project_id raw -)"
id="$("$afs" spawn --project "$project" --json | /usr/bin/plutil -extract workspace.ws_id raw -)"
asset="$("$afs" asset import --project "$project" "$tmp/sample" --json | /usr/bin/plutil -extract asset_id raw -)"
"$afs" asset mount --ws "$id" "$asset" >/dev/null
[[ "$id" == ws-* ]]
work="$AETHERFS_HOME/workspaces/$id/work"
[[ -L "$work/inputs/sample" && ! -w "$work/inputs/sample/data/content" ]]
[[ "$(cat "$work/inputs/sample/link")" == "external source" ]]
printf 'original' > "$work/important"
snap="$("$afs" checkpoint --ws "$id" -m base --json | /usr/bin/plutil -extract snapshot.snap_id raw -)"
[[ "$snap" == snap-* ]]
printf 'uncommitted' > "$work/important"
# At most 128 MiB even if the mount unexpectedly disappears.
if LC_ALL=C dd if=/dev/urandom of="$mnt/fill" bs=65536 count=2048 2>"$tmp/dd.err"; then
    echo "Could not induce a full volume" >&2
    exit 1
fi
grep -qi 'No space left on device' "$tmp/dd.err"
if "$afs" rollback --ws "$id" --to "$snap" --json --json-errors >"$tmp/rollback-failure" 2>&1; then
    echo "Unexpected rollback success at ENOSPC" >&2
    exit 1
fi
grep -Eiq 'space left|disk is full|disk I/O error|os error 28|SQLITE_FULL' "$tmp/rollback-failure" || { head -c 400 "$tmp/rollback-failure"; exit 1; }
[[ "$(head -c 64 "$work/important")" == uncommitted ]]
if "$afs" dehydrate --ws "$id" --json --json-errors >"$tmp/failure" 2>&1; then
    echo "Unexpected dehydrate success at ENOSPC" >&2
    exit 1
fi
grep -Eiq 'space left|disk is full|disk I/O error|os error 28|SQLITE_FULL' "$tmp/failure" || { head -c 400 "$tmp/failure"; exit 1; }
[[ "$(head -c 64 "$work/important")" == uncommitted ]]
rm "$mnt/fill"
db="$AETHERFS_HOME/meta.db"
[[ -f "$db" ]]
[[ "$(sqlite3 "$db" 'PRAGMA query_only=ON; PRAGMA integrity_check;')" == ok ]]
[[ "$(sqlite3 "$db" "PRAGMA query_only=ON; SELECT state FROM workspaces WHERE ws_id='$id'")" == active ]]
[[ "$(sqlite3 "$db" "PRAGMA query_only=ON; SELECT head_snapshot_id FROM workspaces WHERE ws_id='$id'")" == "$snap" ]]
"$afs" repair --json > "$tmp/repair"
"$afs" dehydrate --ws "$id" --json > /dev/null
"$afs" rehydrate --ws "$id" --json > /dev/null
[[ "$(head -c 64 "$work/important")" == uncommitted ]]
"$afs" rollback --ws "$id" --to "$snap" --json > /dev/null
[[ "$(head -c 64 "$work/important")" == original ]]
[[ -L "$work/inputs/sample" && ! -w "$work/inputs/sample/data/content" ]]
[[ "$(cat "$work/inputs/sample/link")" == "external source" ]]
[[ -w "$tmp/sample/data/content" ]]
"$afs" asset verify --project "$project" "$asset" >/dev/null
echo "PASS  Cross-volume asset import, APFS ENOSPC, intact working bytes and HEAD, repair, cold restore and rollback"
