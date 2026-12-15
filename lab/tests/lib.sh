# Fonctions communes des scénarios : $LAB_SH (lab.sh), $VM (nom de la VM), $LAB (dossier du laboratoire).
# shellcheck shell=bash
set -euo pipefail
vm() { "$LAB_SH" ssh "$VM" "$@"; }
# systemctl --user depuis SSH : la session de linger a son propre bus.
vmuser() { vm "export XDG_RUNTIME_DIR=/run/user/\$(id -u); $*"; }
conf() { grep -m1 "^$1=" "$LAB/vms/$VM/conf" | cut -d= -f2-; }
fail() { echo "  ✘ $*" >&2; exit 1; }
ok() { echo "  ✔ $*"; }
note() { echo "  · $*"; }
need_station() { vm test -x .local/bin/astroportd || fail "astroportd absent : lab/lab.sh install $VM"; }
# Attend que la station réponde en HTTP (port 8090 dans la VM), au plus $1 secondes.
wait_http() {
  local n=${1:-60}
  for _ in $(seq "$n"); do
    vm "curl -s -o /dev/null -m 2 http://127.0.0.1:8090/" 2>/dev/null && return 0
    sleep 1
  done
  return 1
}
daemon_pid() { vm "pgrep -u \$(id -u) -x astroportd | head -1"; }
