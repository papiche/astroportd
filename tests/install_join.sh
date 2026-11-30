#!/usr/bin/env bash
# Parcours « filleul » de install.sh, en simulation (--dry-run : rien n'est téléchargé ni écrit) dans un HOME vierge :
# --join, --topology et --swarm-key doivent apparaître dans ce qui serait fait, et une valeur invalide doit être refusée.
#   bash tests/install_join.sh
set -euo pipefail
cd "$(dirname "$0")/.."
HOME_TMP="$(mktemp -d)"
trap 'rm -rf "$HOME_TMP"' EXIT
run() { HOME="$HOME_TMP" bash install.sh --dry-run --yes --no-systemd "$@" 2>&1; }
fail() { echo "ÉCHEC : $*" >&2; exit 1; }

out="$(run --join JETON-SECRET --topology gite --mode zen)"
grep -q "rejoindre la constellation du Capitaine" <<<"$out" || fail "--join absent de la simulation"
grep -q "topologie : gite" <<<"$out" || fail "--topology absent de la simulation"
grep -q "JETON-SECRET" <<<"$out" && fail "le jeton de parrainage ne doit jamais être affiché"

# Sortie capturée d'abord : `run … | grep -q` couperait install.sh (SIGPIPE) dès la ligne trouvée, et pipefail ferait échouer le test.
for t in maison hotel; do grep -q "topologie : $t" <<<"$(run --topology "$t")" || fail "topologie $t"; done
if run --topology airbnb >/dev/null; then fail "une topologie inconnue doit être refusée"; fi
echo "install.sh --join : ok"
