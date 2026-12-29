#!/bin/bash
set -euo pipefail
root="$(cd -P "$(dirname "$0")/.." && pwd -P)"
cd "$root"
output="${1:?Usage: tools/package-trial.sh <new-package-directory>}"
[[ ! -e "$output" && ! -e "$output-macos-arm64.tar.gz" ]] || { echo "Use an empty package destination" >&2; exit 1; }
[[ "$(uname -m)" == arm64 && "$(uname -s)" == Darwin ]] || exit 1
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
cargo build --offline --release --locked --quiet
exe="$CARGO_TARGET_DIR/release/afs"
version="$("$exe" --version)"
expected="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)"
[[ -n "$expected" && "$version" == "afs $expected" ]] || { echo "Unexpected binary version" >&2; exit 1; }
mkdir -p "$output/libexec" "$output/bin" "$output/scripts"
"$exe" version --build-only --json > "$output/BUILD.json"
build="$output/BUILD.json"
[[ "$(plutil -extract channel raw "$build")" == stable && "$(plutil -extract version raw "$build")" == "$expected" ]] || exit 1
if [[ -e .git && "$(plutil -extract commit raw "$build")" != "$(git rev-parse --verify HEAD)" ]]; then
    echo "Build revision differs from the current checkout" >&2
    exit 1
fi
install -m 755 "$exe" "$output/libexec/afs"
install -m 755 trial/bin/afs "$output/bin/afs"
install -m 755 trial/bin/afs "$output/bin/afs-rc"
install -m 755 trial/打开工作台.command "$output/打开工作台.command"
for script in init-demo start-trial-ui stop-trial-ui; do
    install -m 755 "trial/scripts/$script.sh" "$output/scripts/$script.sh"
done
install -m 644 trial/TRIAL-GUIDE.md "$output/TRIAL-GUIDE.md"
install -m 644 RELEASE.md "$output/RELEASE.md"
install -m 644 LICENSE "$output/LICENSE"
printf '%s\n' "$version" > "$output/VERSION"
(cd "$output" && shasum -a 256 bin/* libexec/afs scripts/* *.command *.md LICENSE VERSION BUILD.json > SHA256SUMS)
if [[ "${2:-}" == "--stage-only" ]]; then exit 0; fi
COPYFILE_DISABLE=1 tar -czf "$output-macos-arm64.tar.gz" -C "$(dirname "$output")" "$(basename "$output")"
