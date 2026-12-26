#!/bin/bash
set -euo pipefail
umask 077
root="$(cd -P "$(dirname "$0")/.." && pwd -P)"
export AETHERFS_HOME="$root/trial-home"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_COMMON_DIR
afs="$root/libexec/afs"
src="$root/demo-origin"
[[ -f "$AETHERFS_HOME/.root" ]] && exit 0
if [[ -e "$src" || -e "$AETHERFS_HOME" ]]; then
    echo "已有演示文件或初始化尚未结束。为保护已有内容，未覆盖任何文件。" >&2
    exit 3
fi
mkdir "$src"
for repo in repo-a repo-b repo-c; do
    dir="$src/$repo"
    mkdir -p "$dir/src"
    git -C "$dir" init -q -b main
    git -C "$dir" config user.name "AetherFS Demo"
    git -C "$dir" config user.email "demo@example.invalid"
    printf '# %s\n' "$repo" > "$dir/README.md"
    printf 'pub fn value() -> u32 { 1 }\n' > "$dir/src/lib.rs"
    printf '*.cache\n' > "$dir/.gitignore"
    git -C "$dir" add -A
    git -C "$dir" commit -qm "Initial example"
done
ws="$("$afs" project create "跨仓交付示例" --root "$src" --json | /usr/bin/plutil -extract project.default_ws_id raw -)"
work="$AETHERFS_HOME/workspaces/$ws/work"
[[ "$ws" = ws-* && -d "$work/repo-a/.git" && -d "$work/repo-b/.git" && -d "$work/repo-c/.git" ]]
printf 'pub fn value() -> u32 { 2 }\n' > "$work/repo-a/src/lib.rs"
git -C "$work/repo-a" commit -qam "Update value"
printf 'pub fn value() -> u32 { 3 }\n' > "$work/repo-b/src/lib.rs"
printf '# 变更说明\n\nrepo-b 的待提交修改会在交付副本中提交。\n' > "$work/repo-b/变更说明.md"
printf 'ignored\n' > "$work/repo-b/local.cache"
printf '# 当前任务\n\n完成三个仓库的交付演练。A 已提交，B 尚未提交，C 保持不变。\n' > "$work/STATUS.md"
printf '# 三仓验收报告 v1\n\nA 已提交，B 含本地改动，C 无变化。\n' > "$work/artifacts/三仓验收报告.md"
"$afs" publish --ws "$ws" 三仓验收报告.md --title 三仓验收报告 --kind doc --json >/dev/null
del="$("$afs" delivery create --ws "$ws" --title "三仓交付 v1" --summary "A 与 B 有变更，C 不回流" --json | /usr/bin/plutil -extract delivery.delivery_id raw -)"
[[ "$del" = del-* ]]
printf '# 三仓验收报告 v2（未发布草稿）\n\n此内容不在 v1 交付中。\n' > "$work/artifacts/三仓验收报告.md"
printf '%s\n' "$ws" "$del" > "$AETHERFS_HOME/.demo"
printf '%s\n' "$root" > "$AETHERFS_HOME/.root"
