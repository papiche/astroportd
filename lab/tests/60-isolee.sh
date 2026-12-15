#!/usr/bin/env bash
# Station isolée (P0, COFFRE_STATION.md, KEYOPS.md) : sans Internet, sans TPM, sans gardien joignable. L'installation n'a rien
# demandé de plus (lab.sh install lance `init` sans entrée) ; la station démarre, se juge seule (interface des clés,
# keyops_log) et redémarre sans jamais attendre le réseau.
. "$(dirname "$0")/lib.sh"
need_station
DB=.zen/astroportd/uplanet.db
[[ $(conf net) == closed ]] || fail "scénario prévu pour une VM au réseau fermé (lab/lab.sh net $VM closed)"
vm "curl -s -o /dev/null -m 5 https://1.1.1.1/" 2>/dev/null && fail "Internet joignable depuis la VM"
ok "pas d'Internet"
if [[ $(conf tpm) == yes ]]; then note "VM avec TPM : préférez une VM --no-tpm"; else vm test ! -e /dev/tpmrm0 || fail "TPM présent"; ok "pas de TPM"; fi
wait_http 120 || fail "la station ne répond pas"
ok "service actif, HTTP répond"
# Base : interface des clés présente, aucune opération refusée à la station.
sql() { vm "python3 -c 'import sqlite3,sys; c=sqlite3.connect(\"file:$DB?mode=ro\", uri=True); print(c.execute(sys.argv[1]).fetchone()[0])' \"$1\""; }
[[ $(sql "SELECT count(*) FROM sqlite_master WHERE name='keyops_log'") == 1 ]] || fail "table keyops_log absente"
[[ $(sql "SELECT count(*) FROM pragma_table_info('keyops_log') WHERE name='plane'") == 1 ]] || fail "keyops_log sans colonne plane"
refused=$(sql "SELECT count(*) FROM keyops_log WHERE allowed = 0")
[[ $refused == 0 ]] || fail "$refused opération(s) refusée(s) : $(sql "SELECT group_concat(channel||' '||op||' : '||reason, ' | ') FROM keyops_log WHERE allowed = 0")"
ok "journal des clés présent, aucun refus ($(sql 'SELECT count(*) FROM keyops_log') demande(s) notée(s))"
# doctor (canal cli) : aucune ligne bloquante ; « cles/demandes » sans avertissement.
d="$(vm '.local/bin/astroportd doctor 2>&1' || true)"
grep -q "cles/demandes" <<<"$d" || fail "doctor ne dit rien de cles/demandes"
grep "cles/demandes" <<<"$d" | grep -q "⚠" && fail "doctor : $(grep cles/demandes <<<"$d")"
ok "doctor : $(grep -m1 cles/demandes <<<"$d" | sed 's/^ *//')"
grep "✘" <<<"$d" | sed 's/^/  · doctor : /' || true
# Redémarrage sans réseau : jamais bloqué.
vmuser systemctl --user restart astroportd
t0=$SECONDS
wait_http 90 || fail "pas de réponse 90 s après le redémarrage sans réseau"
ok "redémarrage sans réseau : répond en $((SECONDS - t0)) s"
