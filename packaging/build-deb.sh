#!/usr/bin/env bash
# Fabrique un paquet .deb à partir d'un binaire déjà compilé.
#   packaging/build-deb.sh [BINAIRE] [ARCH]      (défaut : target/release/astroportd, amd64)
# Le paquet installe le binaire dans /usr/bin et une unité systemd *système* facultative (astroportd@.service, une
# instance par compte : `systemctl enable --now astroportd@fred`). Il ne crée aucune clé : `astroportd init` le fait.
set -euo pipefail
cd "$(dirname "$0")/.."
BIN="${1:-target/release/astroportd}"
ARCH="${2:-amd64}"
[ -x "$BIN" ] || { echo "binaire introuvable ou non exécutable : $BIN" >&2; exit 1; }
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
OUT="dist/astroportd_${VERSION}_${ARCH}.deb"
ROOT="$(mktemp -d)"
trap 'rm -rf "$ROOT"' EXIT
install -Dm755 "$BIN" "$ROOT/usr/bin/astroportd"
install -Dm644 packaging/debian/astroportd@.service "$ROOT/lib/systemd/system/astroportd@.service"
install -Dm644 LICENSE "$ROOT/usr/share/doc/astroportd/copyright"
install -Dm644 README.md "$ROOT/usr/share/doc/astroportd/README.md"
mkdir -p "$ROOT/DEBIAN"
sed -e "s/@VERSION@/${VERSION}/" -e "s/@ARCH@/${ARCH}/" packaging/debian/control > "$ROOT/DEBIAN/control"
mkdir -p dist
dpkg-deb --build --root-owner-group "$ROOT" "$OUT" >/dev/null
echo "$OUT"
