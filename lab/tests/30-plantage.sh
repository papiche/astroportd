#!/usr/bin/env bash
# Plantage : le démon est non copiable, un SIGABRT (signal qui produit une copie mémoire ; Rust intercepte SIGSEGV) ne laisse aucune copie, et systemd le relance.
. "$(dirname "$0")/lib.sh"
need_station
wait_http 60 || fail "station injoignable avant l'essai"
pid="$(daemon_pid)"; [[ -n $pid ]] || fail "démon introuvable"
note "core_pattern : $(vm cat /proc/sys/kernel/core_pattern)"
owner="$(vm stat -c %u /proc/"$pid"/environ)"
[[ $owner == 0 ]] || fail "le démon (pid $pid) est copiable : /proc/$pid/environ appartient à l'uid $owner"
ok "démon non copiable (pid $pid)"
before="$(vm "coredumpctl list --no-legend 2>/dev/null | wc -l" || echo 0)"
vm kill -ABRT "$pid"
sleep 8
after="$(vm "coredumpctl list --no-legend 2>/dev/null | wc -l" || echo 0)"
[[ $after == "$before" ]] || fail "copie mémoire enregistrée : $(vm 'coredumpctl list --no-legend | tail -1')"
vm "ls /var/crash 2>/dev/null | grep -i astroportd" && fail "rapport Apport trouvé dans /var/crash"
ok "aucune copie mémoire (coredumpctl et /var/crash)"
wait_http 60 || fail "systemd n'a pas relancé la station"
# Contre-épreuve : protection levée (ASTRO_ALLOW_COREDUMP=1), le même plantage DOIT laisser une copie. Sinon la machine
# ne garde aucune copie de toute façon (Apport ignore un binaire hors paquet) et l'essai ne prouve rien.
D=.config/systemd/user/astroportd.service.d
vmuser "mkdir -p $D; printf '[Service]\nEnvironment=ASTRO_ALLOW_COREDUMP=1\n' > $D/lab-core.conf; systemctl --user daemon-reload; systemctl --user restart astroportd"
wait_http 60 || fail "station injoignable pour la contre-épreuve"
c0="$(vm "coredumpctl list --no-legend 2>/dev/null | wc -l" || echo 0)"
vm kill -ABRT "$(daemon_pid)"
sleep 8
c1="$(vm "coredumpctl list --no-legend 2>/dev/null | wc -l" || echo 0)"
vmuser "rm -f $D/lab-core.conf; systemctl --user daemon-reload; systemctl --user restart astroportd"
wait_http 60 || fail "station non rétablie après la contre-épreuve"
if [[ $c1 == "$c0" ]] && ! vm "ls /var/crash 2>/dev/null | grep -qi astroportd"; then
  note "NON PROUVÉ ici : même sans protection, aucune copie n'est gardée ($(vm cat /proc/sys/kernel/core_pattern | cut -c1-40)…) ; installer systemd-coredump dans la VM"
  exit 2
fi
vm "sudo rm -f /var/crash/*astroportd*" || true
ok "contre-épreuve : sans protection, la copie est bien gardée ; avec, aucune"
new="$(daemon_pid)"; [[ $new != "$pid" ]] || fail "même pid après le plantage"
ok "relancée par systemd (pid $new)"
