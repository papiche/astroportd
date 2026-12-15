#!/usr/bin/env bash
# Test combiné facultatif, nécessite un navigateur installé dans la VM.
. "$(dirname "$0")/lib.sh"
if [[ ${LAB_BROWSER_TEST:-0} != 1 ]]; then
  note "NON EXÉCUTÉ : LAB_BROWSER_TEST=1 lab/lab.sh test NOM 41"
  exit 2
fi
need_station
vmuser 'set -eu
browser=$(command -v chromium || command -v chromium-browser || command -v google-chrome) || exit 1
d=.config/systemd/user/astroportd.service.d
mkdir -p "$d"
file="$d/zz-lab-group.conf"
test ! -e "$file" && test ! -L "$file" || exit 1
cleanup() {
  rm -f "$file"
  systemctl --user daemon-reload
  systemctl --user restart astroportd
}
trap cleanup EXIT
cat >"$file" <<EOF
[Service]
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=full
ProtectKernelTunables=yes
ProtectControlGroups=yes
RestrictSUIDSGID=yes
LockPersonality=yes
RestrictRealtime=yes
RestrictNamespaces=yes
SystemCallArchitectures=native
MemoryDenyWriteExecute=yes
ExecStartPre=/usr/bin/timeout 45 $browser --headless --disable-background-networking --no-first-run --user-data-dir=/tmp/astro-lab-browser --dump-dom data:text/html,astro-browser-ok
EOF
systemctl --user daemon-reload
systemctl --user restart astroportd
id=$(systemctl --user show astroportd -p InvocationID --value)
test -n "$id"
journalctl --user "_SYSTEMD_INVOCATION_ID=$id" --no-pager -o cat | grep -Fq "<body>astro-browser-ok</body>"
for n in $(seq 30); do
  if curl -fsS -o /dev/null -m 2 http://127.0.0.1:8090/; then break; fi
  sleep 1
done
curl -fsS -o /dev/null -m 2 http://127.0.0.1:8090/
code=$(curl -s -o /dev/null -w "%{http_code}" -m 5 -X OPTIONS http://127.0.0.1:8090/dav/)
case "$code" in 2??|401|403) ;; *) exit 1;; esac
systemctl --user is-active --quiet astroportd'
wait_http 45 || fail "station non rétablie"
ok "onze options ensemble, rendu Chromium, HTTP et WebDAV"
