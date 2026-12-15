#!/usr/bin/env bash
# Coupure de courant pendant que la station tourne : au retour, la base SQLite est cohérente et le service repart.
. "$(dirname "$0")/lib.sh"
need_station
wait_http 60 || fail "station injoignable avant l'essai"
# De l'activité en cours d'écriture au moment de la coupure : quelques requêtes en arrière-plan.
vm "for i in \$(seq 200); do curl -s -o /dev/null http://127.0.0.1:8090/ & done; sleep 0.2" || true
"$LAB_SH" crash "$VM"
"$LAB_SH" start "$VM" >/dev/null
wait_http 120 || fail "la station ne repart pas après la coupure"
ok "station repartie après la coupure"
bad="$(vm '.local/bin/astroportd doctor 2>&1 | grep -E "^✘ (base|db|sqlite)" || true')"
[[ -z $bad ]] || fail "doctor : $bad"
for db in $(vm "ls ~/.zen/astroportd/*.db 2>/dev/null"); do
  r="$(vm "python3 -c \"import sqlite3,sys; print(sqlite3.connect('file:'+sys.argv[1]+'?mode=ro', uri=True).execute('PRAGMA integrity_check').fetchone()[0])\" $db")"
  [[ $r == ok ]] || fail "$db : $r"
  ok "$(basename "$db") : integrity_check ok"
done
