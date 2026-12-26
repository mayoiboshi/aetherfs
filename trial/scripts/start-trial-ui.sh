#!/bin/bash
set -euo pipefail
umask 077
root="$(cd -P "$(dirname "$0")/.." && pwd -P)"
cd "$root"
"$root/bin/afs" status --json >/dev/null
home="$root/trial-home"
pidfile="$home/ui.pid"
urlfile="$home/ui.url"
show() {
    head -n 1 "$urlfile"
    if [[ "${AFS_OPEN:-1}" == 1 ]]; then
        open "$(head -n 1 "$urlfile")"
    fi
}
if [[ -f "$pidfile" ]]; then
    read -r pid port < "$pidfile"
    if [[ "$pid" =~ ^[0-9]+$ && "$(ps -ww -p "$pid" -o command= 2>/dev/null || true)" == "$root/libexec/afs ui --port $port" ]]; then
        show
        exit 0
    fi
fi
port="${AFS_PORT:-4742}"
[[ "$port" =~ ^[0-9]+$ ]] || exit 2
for candidate in "$port" 0; do
    # Start a separate session so closing the launching terminal does not stop the UI.
    pid="$(/usr/bin/perl -MPOSIX -e '
        my $pid = fork();
        die "fork failed" unless defined($pid);
        if ($pid) { print $pid; exit 0; }
        POSIX::setsid() >= 0 or die "setsid failed";
        open STDOUT, ">&", 3 or die "cannot redirect output";
        exec @ARGV or die "exec failed";
    ' "$root/bin/afs" ui --port "$candidate" 3>"$urlfile" 2>"$home/ui.log" </dev/null)"
    for tick in {1..120}; do
        if ! kill -0 "$pid" 2>/dev/null; then break; fi
        if grep -q '^http://127\.0\.0\.1:[0-9]*/?token=' "$urlfile"; then
            printf '%s %s\n' "$pid" "$candidate" > "$pidfile"
            show
            exit 0
        fi
        sleep 0.1
    done
    if kill -0 "$pid" 2>/dev/null; then
        echo "启动超时，请查看 trial-home/ui.log" >&2
        exit 1
    fi
done
tail -n 5 "$home/ui.log" >&2
exit 1
