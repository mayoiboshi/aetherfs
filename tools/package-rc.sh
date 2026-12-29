#!/bin/bash
set -euo pipefail
root="$(cd -P "$(dirname "$0")/.." && pwd -P)"
cd "$root"
dest="${1:?Usage: bash tools/package-rc.sh <new-output-directory>}"
[[ "$dest" = /* && ! -e "$dest" && ! -L "$dest" ]] || { echo "Provide a new absolute output directory" >&2; exit 2; }
mkdir "$dest"
export COPYFILE_DISABLE=1
export RUSTFLAGS="${RUSTFLAGS:--D warnings}"
stage="$(mktemp -d "${TMPDIR:-/tmp}/afs-archive.XXXXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
# Derive every distribution filename from the exact staged executable.
bash tools/package-trial.sh "$stage/binary" --stage-only
build="$stage/binary/BUILD.json"
version="$(plutil -extract version raw "$build")"
channel="$(plutil -extract channel raw "$build")"
schema="$(plutil -extract schema_max raw "$build")"
revision="$(plutil -extract commit raw "$build")"
source_id="$(plutil -extract source_id raw "$build")"
[[ "$channel" == "stable" && "$schema" =~ ^[0-9]+$ && "$source_id" =~ ^[a-f0-9]{64}$ ]] || exit 2
name="AetherFS-$version-$channel-schema$schema-${revision:0:12}-${source_id:0:12}"
[[ "$name" =~ ^AetherFS-[0-9][a-zA-Z0-9.-]+$ ]] || exit 2
mkdir "$stage/$name-source"
for item in Cargo.toml Cargo.lock .gitignore LICENSE README.md RELEASE.md PLAN.md crates skills tools trial; do
    cp -Rp "$item" "$stage/$name-source/"
done
printf '%s %s\n' "$revision" "$source_id" > "$stage/$name-source/SOURCE_REVISION"
if find "$stage/$name-source" \( -type l -o -name .git -o -name target -o -name .workspace -o -name .env -o -name '*.db' -o -name 'trial-home' -o -name 'rc-home' -o -name 'demo-origin' -o -name .DS_Store \) -print | grep -q .; then
    echo "Unexpected local or runtime content in sources" >&2
    exit 1
fi
mv "$stage/binary" "$dest/$name"
if [[ "${2:-}" == "--stage-only" ]]; then
    mv "$stage/$name-source" "$dest/"
    exit 0
fi
tar -czf "$dest/$name-macos-arm64.tar.gz" -C "$dest" "$name"
tar -czf "$dest/$name-source.tar.gz" -C "$stage" "$name-source"
cd "$dest"
shasum -a 256 "$name-macos-arm64.tar.gz" "$name-source.tar.gz" > "$name-SHA256SUMS"
shasum -a 256 -c "$name-SHA256SUMS"
