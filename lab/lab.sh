#!/usr/bin/env bash
# Laboratoire QEMU + swtpm d'astroportd : une constellation miniature, isolée, aux identités fictives.
# Voir docs/design/LAB_QEMU.md. Ne touche à aucune station réelle : tout vit dans $ASTRO_LAB_DIR.
#
#   lab/lab.sh deps                      vérifie les outils (rien n'est installé)
#   lab/lab.sh base [noble|jammy]        télécharge l'image Ubuntu cloud et vérifie son SHA-256
#   lab/lab.sh create NOM [options]      VM neuve : disque différentiel, cloud-init, TPM virtuel propre
#        --no-tpm        station ORIGIN sans TPM
#        --secure-boot   UEFI avec Secure Boot (clés Microsoft préchargées, shim Ubuntu)
#        --internet      sortie Internet permise (installation depuis une release, essais Ğ1 ORIGIN)
#        --release R     noble (systemd 255, défaut) ou jammy (systemd 249)
#        --mem MiB --cpus N --disk G
#   lab/lab.sh start|stop|crash NOM      démarrer / arrêt propre / coupure de courant (kill -9 de QEMU)
#   lab/lab.sh ssh NOM [commande]        console SSH (clé propre au laboratoire)
#   lab/lab.sh install NOM [BINAIRE]     copie le binaire local (défaut target/release/astroportd) et lance init ORIGIN ;
#                                        VM --internet : station en lecture seule (ASTRO_LAB_FULL=1 pour tout permettre)
#   lab/lab.sh net NOM open|closed       ouvre ou ferme la sortie Internet (redémarre la VM)
#   lab/lab.sh snap NOM ÉTIQUETTE        photo disque + TPM (VM arrêtée)
#   lab/lab.sh revert NOM ÉTIQUETTE      retour à la photo (VM arrêtée)
#   lab/lab.sh reset NOM                 disque et TPM neufs (même nom, même adresse)
#   lab/lab.sh replace-tpm NOM           TPM neuf, même disque (carte mère changée)
#   lab/lab.sh clone-disk SRC DST        DST reçoit une copie du disque de SRC et un TPM neuf (disque volé)
#   lab/lab.sh destroy NOM               supprime la VM et son TPM
#   lab/lab.sh list                      VM, état, ports
#   lab/lab.sh test NOM [SCÉNARIO…|all]  lance lab/tests/NN-*.sh contre la VM
#   lab/lab.sh constellation             crée a b c d (Âstro, TPM) et e (ORIGIN sans TPM)
set -euo pipefail

LAB="${ASTRO_LAB_DIR:-$HOME/.cache/astroport-lab}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(dirname "$HERE")"
# Réseau des stations entre elles : diffusion multicast locale, sans root ni pont. Aucune route vers l'extérieur.
LAN_MCAST="${ASTRO_LAB_MCAST:-230.77.0.1:7700}"
LAN_NET="10.77.0"
SSH_BASE=2220
# Station d'une VM ouverte sur Internet : aucun effet sur le réseau réel (maillage, transactions primales, nuit, inscriptions).
LAB_READONLY_FLAGS="--no-public-relays --no-p2p --no-mdns --no-crawl --no-primal-init --no-nightly --no-register --no-zen-reactions --no-stun --no-turn"
HTTP_BASE=18090

die() { echo "lab : $*" >&2; exit 1; }
say() { echo "▸ $*"; }
vmdir() { echo "$LAB/vms/$1"; }
need_vm() { [[ -f "$(vmdir "$1")/conf" ]] || die "VM inconnue : $1 (lab/lab.sh list)"; }
conf() { grep -m1 "^$2=" "$(vmdir "$1")/conf" | cut -d= -f2-; }
running() { local p; p="$(vmdir "$1")/vm.pid"; [[ -f $p ]] && kill -0 "$(cat "$p")" 2>/dev/null; }

ovmf() {
  # Fichiers du paquet ovmf (Ubuntu/Mint 24.04) : code + variables, avec ou sans Secure Boot.
  local d=/usr/share/OVMF
  if [[ $1 == sb ]]; then echo "$d/OVMF_CODE_4M.secboot.fd $d/OVMF_VARS_4M.ms.fd"; else echo "$d/OVMF_CODE_4M.fd $d/OVMF_VARS_4M.fd"; fi
}

cmd_deps() {
  local miss=0
  for t in qemu-system-x86_64 qemu-img swtpm swtpm_setup genisoimage ssh scp sha256sum curl; do
    if command -v "$t" >/dev/null; then echo "✔ $t"; else echo "✘ $t"; miss=1; fi
  done
  for f in $(ovmf std) $(ovmf sb); do
    if [[ -r $f ]]; then echo "✔ $f"; else echo "✘ $f"; miss=1; fi
  done
  if [[ -r /dev/kvm && -w /dev/kvm ]]; then echo "✔ /dev/kvm"; else echo "✘ /dev/kvm (groupe kvm)"; miss=1; fi
  if ((miss)); then
    echo
    echo "À installer (une fois, sur la machine hôte) :"
    echo "  sudo apt install qemu-system-x86 qemu-utils swtpm swtpm-tools ovmf genisoimage"
    return 1
  fi
  echo "Prêt. Dossier du laboratoire : $LAB"
}

cmd_base() {
  local rel="${1:-noble}" url sums img
  url="https://cloud-images.ubuntu.com/$rel/current"
  img="$rel-server-cloudimg-amd64.img"
  mkdir -p "$LAB/base"
  cd "$LAB/base"
  say "téléchargement de $url/$img"
  curl -fsSL --retry 3 -o "SHA256SUMS.$rel" "$url/SHA256SUMS"
  [[ -f $img ]] || curl -fsSL --retry 3 -o "$img.part" "$url/$img"
  [[ -f $img.part ]] && mv "$img.part" "$img"
  sums="$(grep " \*\?$img\$" "SHA256SUMS.$rel")" || die "empreinte de $img absente de SHA256SUMS"
  echo "$sums" | sed 's/ \*/  /' | sha256sum -c - || { rm -f "$img"; die "empreinte fausse : image supprimée"; }
  chmod 444 "$img"
  say "image de base vérifiée : $LAB/base/$img (lecture seule, partagée par toutes les VM)"
}

next_index() {
  local i=1
  while grep -qs "^index=$i\$" "$LAB"/vms/*/conf; do i=$((i + 1)); done
  echo "$i"
}

make_seed() {
  # cloud-init : compte « capitaine » (sudo sans mot de passe, clé SSH du laboratoire), deux cartes réseau reconnues par MAC.
  local name=$1 d idx pub
  d="$(vmdir "$name")"; idx="$(conf "$name" index)"
  pub="$(cat "$LAB/id_ed25519.pub")"
  cat >"$d/meta-data" <<EOF
instance-id: lab-$name-$(date +%s)
local-hostname: $name
EOF
  cat >"$d/user-data" <<EOF
#cloud-config
users:
  - name: capitaine
    gecos: Capitaine fictif du laboratoire
    shell: /bin/bash
    sudo: ALL=(ALL) NOPASSWD:ALL
    lock_passwd: true
    ssh_authorized_keys: [$pub]
ssh_pwauth: false
package_update: false
runcmd:
  - [loginctl, enable-linger, capitaine]
  - [sh, -c, "getent group tss >/dev/null && usermod -aG tss capitaine || true"]
  - [sh, -c, "printf '127.0.1.1 $name\n' >> /etc/hosts"]
EOF
  cat >"$d/network-config" <<EOF
version: 2
ethernets:
  wan:
    match: {macaddress: "52:54:00:a5:00:$(printf %02x "$idx")"}
    set-name: wan
    dhcp4: true
  lan:
    match: {macaddress: "52:54:00:a5:01:$(printf %02x "$idx")"}
    set-name: lan
    addresses: [$LAN_NET.$((10 + idx))/24]
EOF
  genisoimage -quiet -output "$d/seed.iso" -volid cidata -joliet -rock "$d/user-data" "$d/meta-data" "$d/network-config"
}

make_tpm() {
  # État TPM propre à la VM, hors du disque : cloner un disque ne clone jamais le TPM.
  local d; d="$(vmdir "$1")"
  rm -rf "$d/tpm"; mkdir -p "$d/tpm"
  swtpm_setup --create-config-files skip-if-exist >/dev/null 2>&1 || true
  if ! swtpm_setup --tpm2 --tpmstate "$d/tpm" --createek --create-ek-cert --create-platform-cert --lock-nvram --overwrite >"$d/tpm-setup.log" 2>&1; then
    # Sans autorité de certification locale : EK sans certificat, suffisant pour sceller.
    swtpm_setup --tpm2 --tpmstate "$d/tpm" --createek --overwrite >>"$d/tpm-setup.log" 2>&1 || die "swtpm_setup a échoué (voir $d/tpm-setup.log)"
  fi
}

make_disk() {
  local name=$1 d rel
  d="$(vmdir "$name")"; rel="$(conf "$name" release)"
  local base="$LAB/base/$rel-server-cloudimg-amd64.img" vars
  [[ -f $base ]] || die "image de base absente : lab/lab.sh base $rel"
  rm -f "$d/disk.qcow2"
  qemu-img create -q -f qcow2 -F qcow2 -b "$base" "$d/disk.qcow2" "$(conf "$name" disk)G"
  read -r _ vars <<<"$(ovmf "$(conf "$name" firmware)")"
  cp "$vars" "$d/OVMF_VARS.fd"
}

cmd_create() {
  local name=${1:-}; shift || true
  [[ $name =~ ^[a-z][a-z0-9-]{0,15}$ ]] || die "nom attendu : minuscules, chiffres, tirets (ex. a, astro-1)"
  [[ -e $(vmdir "$name") ]] && die "$name existe déjà (reset ou destroy)"
  local tpm=yes fw=std net=closed rel=noble mem=2048 cpus=2 disk=12
  while (($#)); do
    case $1 in
      --no-tpm) tpm=no ;;
      --secure-boot) fw=sb ;;
      --internet) net=open ;;
      --release) rel=$2; shift ;;
      --mem) mem=$2; shift ;;
      --cpus) cpus=$2; shift ;;
      --disk) disk=$2; shift ;;
      *) die "option inconnue : $1" ;;
    esac
    shift
  done
  mkdir -p "$LAB/vms"
  [[ -f $LAB/id_ed25519 ]] || ssh-keygen -q -t ed25519 -N '' -C astroport-lab -f "$LAB/id_ed25519"
  local idx d; idx="$(next_index)"; d="$(vmdir "$name")"
  mkdir -p "$d"
  cat >"$d/conf" <<EOF
index=$idx
tpm=$tpm
firmware=$fw
net=$net
release=$rel
mem=$mem
cpus=$cpus
disk=$disk
ssh=$((SSH_BASE + idx))
http=$((HTTP_BASE + idx))
lan=$LAN_NET.$((10 + idx))
EOF
  make_disk "$name"
  make_seed "$name"
  [[ $tpm == yes ]] && make_tpm "$name"
  say "$name créée : TPM=$tpm, firmware=$fw, réseau=$net, $rel, ssh 127.0.0.1:$((SSH_BASE + idx)), LAN $LAN_NET.$((10 + idx))"
}

cmd_start() {
  local name=$1 d; need_vm "$name"; d="$(vmdir "$name")"
  running "$name" && { say "$name tourne déjà"; return; }
  local code vars tpmargs=() sb=()
  read -r code vars <<<"$(ovmf "$(conf "$name" firmware)")"
  if [[ $(conf "$name" firmware) == sb ]]; then
    sb=(-global "driver=cfi.pflash01,property=secure,value=on")
  fi
  if [[ $(conf "$name" tpm) == yes ]]; then
    rm -f "$d/swtpm.sock"
    swtpm socket --tpm2 --tpmstate dir="$d/tpm" --ctrl type=unixio,path="$d/swtpm.sock" \
      --pid file="$d/swtpm.pid" --log file="$d/swtpm.log",level=1 --daemon
    for _ in $(seq 50); do [[ -S $d/swtpm.sock ]] && break; sleep 0.1; done
    tpmargs=(-chardev "socket,id=chrtpm,path=$d/swtpm.sock" -tpmdev "emulator,id=tpm0,chardev=chrtpm" -device "tpm-tis,tpmdev=tpm0")
  fi
  local restrict=on; [[ $(conf "$name" net) == open ]] && restrict=off
  local idx; idx="$(conf "$name" index)"
  qemu-system-x86_64 -name "lab-$name" \
    -machine q35,accel=kvm,smm=on -cpu host -smp "$(conf "$name" cpus)" -m "$(conf "$name" mem)" \
    "${sb[@]}" \
    -drive if=pflash,format=raw,unit=0,readonly=on,file="$code" \
    -drive if=pflash,format=raw,unit=1,file="$d/OVMF_VARS.fd" \
    -drive file="$d/disk.qcow2",if=virtio,format=qcow2 \
    -drive file="$d/seed.iso",media=cdrom,format=raw \
    -netdev "user,id=wan,restrict=$restrict,hostfwd=tcp:127.0.0.1:$(conf "$name" ssh)-:22,hostfwd=tcp:127.0.0.1:$(conf "$name" http)-:8090" \
    -device "virtio-net-pci,netdev=wan,mac=52:54:00:a5:00:$(printf %02x "$idx")" \
    -netdev "socket,id=lan,mcast=$LAN_MCAST,localaddr=127.0.0.1" \
    -device "virtio-net-pci,netdev=lan,mac=52:54:00:a5:01:$(printf %02x "$idx")" \
    "${tpmargs[@]}" \
    -qmp "unix:$d/qmp.sock,server,nowait" -display none -serial "file:$d/console.log" \
    -pidfile "$d/vm.pid" -daemonize
  say "$name démarrée (console : $d/console.log) ; attente de SSH…"
  wait_ssh "$name"
}

ssh_opts() {
  echo "-i $LAB/id_ed25519 -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=3 -p $(conf "$1" ssh)"
}

wait_ssh() {
  local name=$1
  for _ in $(seq 120); do
    # shellcheck disable=SC2046
    ssh $(ssh_opts "$name") capitaine@127.0.0.1 true 2>/dev/null && { say "$name joignable"; return 0; }
    running "$name" || die "$name s'est arrêtée (voir $(vmdir "$name")/console.log)"
    sleep 2
  done
  die "$name ne répond pas en SSH après 4 min"
}

cmd_ssh() {
  local name=$1; shift; need_vm "$name"
  # shellcheck disable=SC2046
  ssh $(ssh_opts "$name") capitaine@127.0.0.1 "$@"
}

cmd_stop() {
  local name=$1 d; need_vm "$name"; d="$(vmdir "$name")"
  running "$name" || { say "$name est arrêtée"; stop_tpm "$name"; return; }
  cmd_ssh "$name" sudo systemctl poweroff 2>/dev/null || true
  for _ in $(seq 60); do running "$name" || break; sleep 1; done
  running "$name" && { say "arrêt propre trop long : coupure"; kill -KILL "$(cat "$d/vm.pid")"; }
  stop_tpm "$name"
  say "$name arrêtée"
}

stop_tpm() {
  local p; p="$(vmdir "$1")/swtpm.pid"
  [[ -f $p ]] && kill "$(cat "$p")" 2>/dev/null || true
  rm -f "$p"
}

cmd_crash() {
  # Coupure de courant : QEMU tué sans prévenir le système invité (caches disque perdus comme sur une vraie machine).
  local name=$1 d; need_vm "$name"; d="$(vmdir "$name")"
  running "$name" || die "$name n'est pas démarrée"
  kill -KILL "$(cat "$d/vm.pid")"
  sleep 0.5
  stop_tpm "$name"
  say "$name : courant coupé"
}

lab_readonly() {
  # Drop-in qui ajoute les options de lecture seule à l'ExecStart de l'unité (s'il existe déjà).
  cmd_ssh "$1" 'U=~/.config/systemd/user/astroportd.service; [ -f $U ] || exit 0; D=$U.d; mkdir -p $D; X=$(grep ^ExecStart= $U);
    printf "[Service]\nExecStart=\n%s %s\n" "$X" "'"$LAB_READONLY_FLAGS"'" > $D/lab-lecture.conf;
    XDG_RUNTIME_DIR=/run/user/$(id -u) systemctl --user daemon-reload'
}

cmd_install() {
  local name=$1 bin=${2:-$REPO/target/release/astroportd}; need_vm "$name"
  [[ -x $bin ]] || die "binaire absent : $bin (cargo build --release -p astroportd)"
  local idx; idx="$(conf "$name" index)"
  # shellcheck disable=SC2046
  scp -q $(ssh_opts "$name" | sed 's/-p /-P /') "$bin" capitaine@127.0.0.1:/tmp/astroportd
  # Identité fictive : courriel en .invalid (RFC 2606), position fictive, constellation ORIGIN.
  # VM ouverte sur Internet : la station LIT la chaîne et l'indexeur, mais ne rejoint pas le maillage ORIGIN réel, n'envoie
  # aucune transaction primale et ne lance pas les tâches de nuit. Posé AVANT tout démarrage : `init` relance lui-même une
  # unité existante. ASTRO_LAB_FULL=1 pour tout permettre.
  local readonly_mode=0
  [[ $(conf "$name" net) == open && ${ASTRO_LAB_FULL:-0} != 1 ]] && readonly_mode=1
  cmd_ssh "$name" 'cloud-init status --wait >/dev/null; export XDG_RUNTIME_DIR=/run/user/$(id -u); systemctl --user stop astroportd 2>/dev/null; rm -f ~/.config/systemd/user/astroportd.service.d/lab-lecture.conf; true'
  if ((readonly_mode)); then lab_readonly "$name"; fi
  # Groupe tss ajouté par cloud-init : le gestionnaire utilisateur, démarré avant par le linger, est relancé pour l'avoir
  # (il relance aussi une station déjà activée : la lecture seule est donc posée avant).
  cmd_ssh "$name" 'sudo systemctl restart "user@$(id -u)"'
  cmd_ssh "$name" "set -e; install -D -m 0755 /tmp/astroportd ~/.local/bin/astroportd; rm /tmp/astroportd;
    ~/.local/bin/astroportd init --mode origin --email capitaine-$name@lab.invalid --lat 43.$((60 + idx)) --lon 1.$((44 + idx)) \
      --topology maison --visio aucune --systemd </dev/null"
  if ((readonly_mode)); then
    lab_readonly "$name"
    say "$name : Internet ouvert, station en lecture seule ($LAB_READONLY_FLAGS)"
  fi
  cmd_ssh "$name" 'export XDG_RUNTIME_DIR=/run/user/$(id -u); systemctl --user daemon-reload; systemctl --user enable --now astroportd'
  say "$name : astroportd installé (station ORIGIN, Capitaine capitaine-$name@lab.invalid)"
}

cmd_net() {
  # Ouvre ou ferme la sortie Internet d'une VM (pris en compte au prochain démarrage).
  local name=$1 mode=${2:-}; need_vm "$name"
  [[ $mode == open || $mode == closed ]] || die "net NOM open|closed"
  sed -i "s/^net=.*/net=$mode/" "$(vmdir "$name")/conf"
  if running "$name"; then cmd_stop "$name"; cmd_start "$name"; fi
  say "$name : réseau $mode"
}

cmd_snap() {
  local name=$1 tag=$2 d; need_vm "$name"; d="$(vmdir "$name")"
  running "$name" && die "arrêtez d'abord $name (lab/lab.sh stop $name)"
  qemu-img snapshot -c "$tag" "$d/disk.qcow2"
  mkdir -p "$d/snaps"
  [[ -d $d/tpm ]] && tar -C "$d" -cf "$d/snaps/$tag.tpm.tar" tpm
  cp "$d/OVMF_VARS.fd" "$d/snaps/$tag.vars.fd"
  say "$name : photo « $tag » (disque, TPM, variables UEFI)"
}

cmd_revert() {
  local name=$1 tag=$2 d; need_vm "$name"; d="$(vmdir "$name")"
  running "$name" && die "arrêtez d'abord $name"
  qemu-img snapshot -a "$tag" "$d/disk.qcow2"
  if [[ -f $d/snaps/$tag.tpm.tar ]]; then rm -rf "$d/tpm"; tar -C "$d" -xf "$d/snaps/$tag.tpm.tar"; fi
  cp "$d/snaps/$tag.vars.fd" "$d/OVMF_VARS.fd"
  say "$name : revenue à « $tag »"
}

cmd_reset() {
  local name=$1; need_vm "$name"
  running "$name" && cmd_stop "$name"
  make_disk "$name"; make_seed "$name"
  [[ $(conf "$name" tpm) == yes ]] && make_tpm "$name"
  rm -rf "$(vmdir "$name")/snaps"
  say "$name : disque et TPM neufs"
}

cmd_replace_tpm() {
  local name=$1; need_vm "$name"
  [[ $(conf "$name" tpm) == yes ]] || die "$name n'a pas de TPM"
  running "$name" && cmd_stop "$name"
  make_tpm "$name"
  say "$name : TPM remplacé, disque inchangé"
}

cmd_clone_disk() {
  local src=$1 dst=$2; need_vm "$src"
  running "$src" && die "arrêtez d'abord $src"
  cmd_create "$dst" --release "$(conf "$src" release)"
  # Copie autonome (pas de chaîne vers le disque de SRC) : c'est le disque emporté par un voleur.
  qemu-img convert -q -O qcow2 "$(vmdir "$src")/disk.qcow2" "$(vmdir "$dst")/disk.qcow2"
  say "$dst : disque de $src, TPM neuf (scénario disque volé)"
}

cmd_destroy() {
  local name=$1; need_vm "$name"
  running "$name" && cmd_crash "$name"
  stop_tpm "$name"
  rm -rf "$(vmdir "$name")"
  say "$name supprimée"
}

cmd_list() {
  printf '%-10s %-8s %-4s %-4s %-7s %-6s %-6s %s\n' NOM ÉTAT TPM SB RÉSEAU SSH HTTP LAN
  for c in "$LAB"/vms/*/conf; do
    [[ -f $c ]] || continue
    local n; n="$(basename "$(dirname "$c")")"
    local st=arrêtée; running "$n" && st=marche
    local secure=non; [[ $(conf "$n" firmware) == sb ]] && secure=oui
    printf '%-10s %-8s %-4s %-4s %-7s %-6s %-6s %s\n' "$n" "$st" "$(conf "$n" tpm)" "$secure" "$(conf "$n" net)" "$(conf "$n" ssh)" "$(conf "$n" http)" "$(conf "$n" lan)"
  done
}

# Mise à jour d'une station déjà installée : nouveau binaire, redémarrage ; ni `init`, ni changement de configuration.
cmd_upgrade() {
  local name=$1 bin=${2:-$REPO/target/release/astroportd}; need_vm "$name"
  [[ -x $bin ]] || die "binaire absent : $bin (cargo build --release -p astroportd)"
  # shellcheck disable=SC2046
  scp -q $(ssh_opts "$name" | sed 's/-p /-P /') "$bin" capitaine@127.0.0.1:/tmp/astroportd
  cmd_ssh "$name" 'set -e; export XDG_RUNTIME_DIR=/run/user/$(id -u); install -D -m 0755 /tmp/astroportd ~/.local/bin/astroportd; rm /tmp/astroportd; systemctl --user restart astroportd'
  say "$name : binaire remplacé ($(cmd_ssh "$name" '.local/bin/astroportd --version' | tr -d '\n')), station redémarrée"
}
cmd_test() {
  local name=$1; shift; need_vm "$name"
  local want=("$@"); ((${#want[@]})) || want=(all)
  local ok=0 ko=0 open=0 t
  for t in "$HERE"/tests/[0-9][0-9]-*.sh; do
    local id; id="$(basename "$t" .sh)"
    if [[ ${want[0]} != all ]] && ! printf '%s\n' "${want[@]}" | grep -qx -e "$id" -e "${id#*-}" -e "${id%%-*}"; then continue; fi
    echo "━━ $id ($name)"
    local rc=0
    LAB="$LAB" VM="$name" LAB_SH="$0" bash "$t" || rc=$?
    case $rc in
      0) ok=$((ok + 1)); echo "✔ $id" ;;
      2) open=$((open + 1)); echo "? $id (non concluant)" ;;
      *) ko=$((ko + 1)); echo "✘ $id" ;;
    esac
  done
  echo "━━ $ok réussi(s), $ko échoué(s), $open non concluant(s)"
  ((ko == 0))
}

cmd_constellation() {
  for n in a b c d; do [[ -e $(vmdir "$n") ]] || cmd_create "$n"; done
  [[ -e $(vmdir e) ]] || cmd_create e --no-tpm
  say "constellation créée : a (Capitaine Âstro), b c d (Capitaines amis, gardiens), e (ORIGIN sans TPM)"
}

main() {
  local c=${1:-help}; shift || true
  case $c in
    deps) cmd_deps ;;
    base) cmd_base "$@" ;;
    create) cmd_create "$@" ;;
    start) for n in "$@"; do cmd_start "$n"; done ;;
    stop) for n in "$@"; do cmd_stop "$n"; done ;;
    crash) cmd_crash "$@" ;;
    ssh) cmd_ssh "$@" ;;
    install) cmd_install "$@" ;;
    upgrade) cmd_upgrade "$@" ;;
    net) cmd_net "$@" ;;
    snap) cmd_snap "$@" ;;
    revert) cmd_revert "$@" ;;
    reset) cmd_reset "$@" ;;
    replace-tpm) cmd_replace_tpm "$@" ;;
    clone-disk) cmd_clone_disk "$@" ;;
    destroy) for n in "$@"; do cmd_destroy "$n"; done ;;
    list) cmd_list ;;
    test) cmd_test "$@" ;;
    constellation) cmd_constellation ;;
    help | -h | --help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//' ;;
    *) die "commande inconnue : $c (lab/lab.sh help)" ;;
  esac
}

main "$@"
