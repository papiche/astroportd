#!/usr/bin/env bash
# Démarrage autonome : après un redémarrage, la station repart seule, sans session ouverte (linger), et répond.
. "$(dirname "$0")/lib.sh"
need_station
vmuser systemctl --user is-enabled astroportd >/dev/null || fail "unité utilisateur non activée"
vm sudo systemctl reboot || true
sleep 5
"$LAB_SH" start "$VM" >/dev/null 2>&1 || true   # sans effet si QEMU tourne toujours (redémarrage interne)
for _ in $(seq 90); do vm true 2>/dev/null && break; sleep 2; done
wait_http 120 || fail "la station ne répond pas 2 min après le redémarrage"
ok "service actif après redémarrage, sans session : $(vmuser systemctl --user is-active astroportd)"
