#!/bin/bash
set -euo pipefail
root="$(cd -P "$(dirname "$0")/.." && pwd -P)"
pidfile="$root/trial-home/ui.pid"
[[ -f "$pidfile" ]] || exit 0
read -r pid port < "$pidfile"
[[ "$pid" =~ ^[0-9]+$ && "$port" =~ ^[0-9]+$ ]] || exit 2
if kill -0 "$pid" 2>/dev/null; then
    if [[ "$(ps -ww -p "$pid" -o command= 2>/dev/null || true)" != "$root/libexec/afs ui --port $port" ]]; then
        echo "进程不属于当前试用目录，已拒绝停止。" >&2
        exit 3
    fi
    kill -TERM "$pid"
    for tick in {1..50}; do
        if ! kill -0 "$pid" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if kill -0 "$pid" 2>/dev/null; then echo "进程尚未退出。" >&2; exit 1; fi
fi
rm -f "$pidfile" "$root/trial-home/ui.url"
