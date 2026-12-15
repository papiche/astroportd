#!/usr/bin/env bash
# systemd et TPM : version, présence du TPM selon la VM, credentials possibles ou non, ce qu'en dit doctor.
. "$(dirname "$0")/lib.sh"
v="$(vm "systemctl --version | head -1 | awk '{print \$2}'")"
note "systemd $v"
if [[ $(conf tpm) == yes ]]; then
  vm test -e /dev/tpmrm0 || fail "TPM attendu, /dev/tpmrm0 absent"
  ok "TPM virtuel visible : $(vm ls -l /dev/tpmrm0)"
  vm "systemd-creds has-tpm2" >/dev/null 2>&1 && ok "systemd-creds has-tpm2 : oui" || note "systemd-creds has-tpm2 : $(vm 'systemd-creds has-tpm2 2>&1 | tr "\n" " "' || true)"
  if vm "echo essai | systemd-creds encrypt --with-key=tpm2 --name=lab - /tmp/lab.cred && sudo systemd-creds decrypt --name=lab /tmp/lab.cred - " 2>/dev/null | grep -qx essai; then
    ok "scellement TPM système : chiffre puis déchiffre"
  else
    note "scellement TPM système impossible ici"
  fi
else
  vm test ! -e /dev/tpmrm0 || fail "VM sans TPM, /dev/tpmrm0 présent"
  ok "pas de TPM, comme prévu"
fi
if ((v >= 256)); then
  vm "systemd-creds --user list" >/dev/null 2>&1 && ok "credentials utilisateur (--user) disponibles" || note "systemd-creds --user refusé"
else
  note "systemd $v < 256 : pas de credentials utilisateur (--user), repli prévu par COFFRE_STATION §6"
fi
vm test -x .local/bin/astroportd && note "doctor : $(vm '.local/bin/astroportd doctor 2>&1 | grep coffre/matériel')"
vm "mokutil --sb-state 2>/dev/null" | sed 's/^/  · /' || true
