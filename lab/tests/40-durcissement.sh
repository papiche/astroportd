#!/usr/bin/env bash
# Options de bac à sable systemd, une par une : la station démarre-t-elle, sert-elle encore HTTP et WebDAV ?
# Évaluation : le scénario n'échoue que si la station ne marche pas sans option. Le tableau dit ce que chaque option casse.
. "$(dirname "$0")/lib.sh"
need_station
D=.config/systemd/user/astroportd.service.d
OPTS=(
  "NoNewPrivileges=yes"
  "PrivateTmp=yes"
  "ProtectSystem=full"
  "ProtectKernelTunables=yes"
  "ProtectKernelModules=yes"
  "ProtectControlGroups=yes"
  "RestrictSUIDSGID=yes"
  "LockPersonality=yes"
  "RestrictRealtime=yes"
  "RestrictNamespaces=yes"
  "SystemCallArchitectures=native"
  "MemoryDenyWriteExecute=yes"
  "PrivateDevices=yes"
)
probe() {
  vmuser "mkdir -p $D; systemctl --user daemon-reload; systemctl --user restart astroportd" || return 1
  sleep 3
  local st; st="$(vmuser systemctl --user is-active astroportd || true)"
  [[ $st == active ]] || { echo "service $st"; return 1; }
  wait_http 30 || { echo "HTTP muet"; return 1; }
  local dav; dav="$(vm "curl -s -o /dev/null -w %{http_code} -X OPTIONS -m 5 http://127.0.0.1:8090/dav/")"
  # Toute réponse HTTP vaut « WebDAV vivant » (401 sans compte) ; 000 ou 5xx = cassé.
  [[ $dav != 000 && $dav != 5* ]] || { echo "WebDAV $dav"; return 1; }
  echo "ok"
}
vm "rm -f $D/lab-hardening.conf"
base="$(probe)" || fail "sans option, la station ne marche pas : $base"
ok "référence sans option : $base"
for o in "${OPTS[@]}"; do
  vm "mkdir -p $D && printf '[Service]\n%s\n' '$o' > $D/lab-hardening.conf"
  r="$(probe || true)"
  [[ $r == ok ]] && printf '  ✔ %-32s %s\n' "$o" "$r" || printf '  ✘ %-32s %s ; journal : %s\n' "$o" "$r" "$(vmuser 'journalctl --user -u astroportd -n 3 --no-pager -o cat' | tr '\n' ' ' | cut -c1-160)"
done
vm "rm -f $D/lab-hardening.conf"
probe >/dev/null || fail "la station ne repart pas après le retrait des options"
ok "options retirées, station rétablie"
