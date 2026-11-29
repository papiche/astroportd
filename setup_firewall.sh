#!/usr/bin/env bash
# setup_firewall.sh — règle le pare-feu (ufw) et fail2ban d'une station astroportd, et dit au Capitaine ce qu'il lui reste à faire.
#
#   sudo bash setup_firewall.sh [--apply] [--ssh-port N]... [--web] [--duniter] [--no-fail2ban] [--yes]
#
# Sans --apply, rien n'est modifié : le script montre l'état actuel, les règles qu'il poserait et la liste des
# redirections de ports à faire sur la box. Avec --apply, il pose ces règles.
#
# Ce qu'il fait (seulement en --apply) :
#   1. ufw : entrée refusée par défaut, sortie permise ; il AJOUTE des règles, il n'efface jamais celles qui existent
#      (contrairement à Astroport.ONE/admin/system/firewall.sh, qui repart de zéro : à préférer pour une station Astroport.ONE
#      complète, avec Docker, NPM, WireGuard) ;
#   2. SSH d'abord : le(s) port(s) de sshd et celui de la session en cours sont permis avant d'activer ufw (pas de portes
#      fermées derrière soi) ; --ssh-port ajoute un port ;
#   3. ouvre ce qu'une station a besoin de montrer à Internet :
#        4001 tcp+udp      Kubo, réseau IPFS des stations (si kubo est installé)
#        4101-4110 tcp     astroportd, maillage P2P
#        8090 udp          astroportd, visio (STUN et relais d'appel)
#        80, 443 tcp       seulement avec --web, ou si quelque chose y écoute (Nginx Proxy Manager)
#        30333 tcp+udp     seulement avec --duniter (miroir Duniter v2s)
#      et, depuis le réseau local seulement : 8090/tcp (l'interface d'astroportd, derrière un proxy d'une autre machine) ;
#   4. fail2ban : bannit une heure l'adresse qui rate 5 fois sa connexion SSH en 10 minutes (réseaux locaux exemptés).
#
# Jamais ouverts à Internet : 5001 (API IPFS : donne la main sur le nœud), 8080 (passerelle IPFS), 12345, 54321, 7777.
# Ils sont atteints par le proxy (443) ou depuis le réseau local.
#
# ufw ne ferme pas la box : les redirections de ports (étape à la main) sont affichées en fin de script.

set -euo pipefail

APPLY=0; WEB=0; DUNITER=0; F2B=1; YES=0
SSH_PORTS=()

say()  { printf '%s\n' "$*"; }
warn() { printf '⚠  %s\n' "$*" >&2; }
die()  { printf '✘ %s\n' "$*" >&2; exit 1; }
usage() { sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; }

while [ $# -gt 0 ]; do
  case "$1" in
    --apply)        APPLY=1 ;;
    --ssh-port)     shift; SSH_PORTS+=("${1:?--ssh-port attend un numéro}") ;;
    --web)          WEB=1 ;;
    --duniter)      DUNITER=1 ;;
    --no-fail2ban)  F2B=0 ;;
    --yes|-y)       YES=1 ;;
    -h|--help)      usage; exit 0 ;;
    *) usage >&2; die "option inconnue : $1" ;;
  esac
  shift
done

[ "$(uname -s)" = Linux ] || die "Linux seulement."
[ "$(id -u)" = 0 ] || die "à lancer avec sudo : sudo bash $0 ${*:-}"

confirm() { # question
  [ "$YES" = 1 ] && return 0
  [ -r /dev/tty ] || return 1
  local a; printf '%s [o/N] ' "$1" > /dev/tty; read -r a < /dev/tty || a=""
  case "$a" in o|O|oui|Oui|y|Y) return 0 ;; *) return 1 ;; esac
}

if command -v apt-get >/dev/null 2>&1; then PM=apt
elif command -v dnf >/dev/null 2>&1; then PM=dnf
elif command -v pacman >/dev/null 2>&1; then PM=pacman
else PM=""; fi

install_pkg() { # nom
  case "$PM" in
    apt)    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends -o DPkg::Lock::Timeout=120 "$1" ;;
    dnf)    dnf install -y "$1" ;;
    pacman) pacman -S --noconfirm --needed "$1" ;;
    *)      return 1 ;;
  esac
}

listening() { # port proto → 0 si quelque chose écoute
  ss -H -ln"${2:0:1}" 2>/dev/null | awk '{print $4}' | grep -Eq "[:.]$1\$"
}

# --- 1. Ports SSH à ne jamais fermer ------------------------------------------------------------------------------
if command -v sshd >/dev/null 2>&1; then
  while read -r p; do [ -n "$p" ] && SSH_PORTS+=("$p"); done < <(sshd -T 2>/dev/null | awk '$1=="port"{print $2}')
fi
[ -n "${SSH_CONNECTION:-}" ] && SSH_PORTS+=("$(awk '{print $4}' <<< "$SSH_CONNECTION")")
[ ${#SSH_PORTS[@]} -gt 0 ] || SSH_PORTS=(22)
mapfile -t SSH_PORTS < <(printf '%s\n' "${SSH_PORTS[@]}" | sort -un)

# --- 2. Les règles voulues ----------------------------------------------------------------------------------------
RULES=()   # "port/proto|commentaire"
for p in "${SSH_PORTS[@]}"; do RULES+=("$p/tcp|SSH administration"); done
if command -v ipfs >/dev/null 2>&1 || listening 4001 tcp; then
  RULES+=("4001/tcp|Kubo P2P" "4001/udp|Kubo P2P (QUIC)")
fi
RULES+=("4101:4110/tcp|astroportd maillage P2P" "8090/udp|astroportd visio STUN/TURN")
if [ "$WEB" = 1 ] || listening 80 tcp || listening 443 tcp; then
  RULES+=("80/tcp|HTTP (proxy)" "443/tcp|HTTPS (proxy)")
fi
if [ "$DUNITER" = 1 ]; then RULES+=("30333/tcp|Duniter v2s P2P" "30333/udp|Duniter v2s P2P (libp2p)"); fi
LAN_RANGES=(192.168.0.0/16 10.0.0.0/8 172.16.0.0/12 fe80::/10 fc00::/7)

say "════════════════════════════════════════════════════════════════════"
say "  Pare-feu de la station $(hostname)  ($([ "$APPLY" = 1 ] && echo "application" || echo "plan : rien n'est modifié, ajoutez --apply"))"
say "════════════════════════════════════════════════════════════════════"

# --- 3. État actuel -----------------------------------------------------------------------------------------------
say ""
say "▶ État actuel"
if command -v ufw >/dev/null 2>&1; then
  say "  ufw : $(ufw status | head -n 1)"
else
  say "  ufw : non installé"
fi
say "  ports qui écoutent sur toutes les interfaces (ce que le pare-feu doit filtrer) :"
ss -H -lntup 2>/dev/null | awk '$5 !~ /^(127\.|\[::1\]|\[fe80)/ {printf "    %-4s %-28s %s\n", $1, $5, $7}' | sort -u | head -30
if command -v docker >/dev/null 2>&1 && docker ps -q 2>/dev/null | grep -q .; then
  warn "Docker est actif : il publie ses ports directement (iptables), en contournant ufw. Un port publié par « -p 8080:80 »"
  warn "  reste ouvert même si ufw le refuse. Préférez « -p 127.0.0.1:8080:80 » pour ce qui ne doit pas sortir."
fi
if listening 5001 tcp && ss -H -lnt 2>/dev/null | awk '{print $4}' | grep -Eq '^(0\.0\.0\.0|\*|\[::\]):5001$'; then
  warn "l'API IPFS (5001) écoute sur toutes les interfaces : elle donne la main sur le nœud. ufw la bloquera, mais mettez"
  warn "  « ipfs config Addresses.API /ip4/127.0.0.1/tcp/5001 » si aucune autre machine du réseau local n'en a besoin."
fi

# --- 4. Plan ------------------------------------------------------------------------------------------------------
say ""
say "▶ Règles ufw (ajoutées, rien n'est effacé)"
for r in "${RULES[@]}"; do say "  ouvrir ${r%%|*}   ${r#*|}"; done
say "  depuis le réseau local seulement : 8090/tcp (interface d'astroportd)"
say "  fail2ban : $([ "$F2B" = 1 ] && echo "oui (SSH, ports ${SSH_PORTS[*]})" || echo "non (--no-fail2ban)")"

# --- 5. Application -----------------------------------------------------------------------------------------------
if [ "$APPLY" = 1 ]; then
  say ""
  say "▶ Application"
  if ! command -v ufw >/dev/null 2>&1; then install_pkg ufw || die "installez ufw vous-même (installation impossible)"; fi
  if [ -f /etc/default/ufw ]; then sed -i 's/^IPV6=no/IPV6=yes/' /etc/default/ufw; fi
  systemctl enable ufw >/dev/null 2>&1 || true

  # SSH avant tout : si ufw s'active sans lui, la session ouverte reste mais la suivante est refusée.
  for r in "${RULES[@]}"; do ufw allow "${r%%|*}" comment "${r#*|}" >/dev/null && say "  ✔ ${r%%|*}  ${r#*|}"; done
  for net in "${LAN_RANGES[@]}"; do ufw allow from "$net" to any port 8090 proto tcp comment "astroportd interface (réseau local)" >/dev/null; done
  say "  ✔ 8090/tcp depuis le réseau local"
  ufw default deny incoming >/dev/null
  ufw default allow outgoing >/dev/null
  if ufw status | head -n 1 | grep -qiE 'inactive|inactif'; then
    ufw --force enable >/dev/null && say "  ✔ ufw activé"
  else
    ufw reload >/dev/null && say "  ✔ ufw déjà actif : règles rechargées"
  fi

  if [ "$F2B" = 1 ]; then
    if ! command -v fail2ban-client >/dev/null 2>&1; then install_pkg fail2ban || warn "fail2ban non installé"; fi
    if command -v fail2ban-client >/dev/null 2>&1; then
      JAIL=/etc/fail2ban/jail.d/astroport.local
      if [ -e "$JAIL" ]; then
        say "  ✔ fail2ban : $JAIL existe déjà, gardé tel quel"
      else
        mkdir -p /etc/fail2ban/jail.d
        {
          printf '[DEFAULT]\nbantime  = 1h\nfindtime = 10m\nmaxretry = 5\nignoreip = 127.0.0.1/8 ::1 192.168.0.0/16 10.0.0.0/8 172.16.0.0/12\n\n'
          printf '[sshd]\nenabled = true\nport    = %s\nbackend = systemd\n' "$(IFS=,; echo "${SSH_PORTS[*]}")"
        } > "$JAIL"
        say "  ✔ fail2ban : $JAIL écrit"
      fi
      systemctl enable --now fail2ban >/dev/null 2>&1 && systemctl restart fail2ban && say "  ✔ fail2ban actif"
    fi
  fi
  say ""
  ufw status verbose | sed 's/^/  /'
fi

# --- 6. Ce que le Capitaine doit faire ----------------------------------------------------------------------------
say ""
say "▶ À faire par le Capitaine (ufw ne touche pas la box)"
cat <<TXT
  Sur la box (« Redirections de ports », vers l'adresse locale de cette machine) :
    4001  TCP et UDP     Kubo : sans lui, les autres stations ne joignent pas votre contenu IPFS
    4101  TCP           astroportd : maillage P2P entre stations
    8090  UDP           astroportd : visio (appels vidéo hors du réseau local)
    80 et 443  TCP      seulement si cette station sert un site (Nginx Proxy Manager) ; sinon ne rien rediriger
    SSH : redirigez un port WAN élevé (par exemple 2222) vers le 22 de la machine, pas le 22 lui-même.
  Ne redirigez JAMAIS : 5001 (API IPFS), 8080, 12345, 54321, 7777. Ils passent par le proxy (443).
  Une adresse IP fixe locale (réservation DHCP dans la box) évite que les redirections pointent vers une autre machine.
  Contrôler depuis l'extérieur (un téléphone en 4G) : « nc -vz <adresse publique> 4001 » doit répondre « succeeded ».
  Contrôler les ports vus de dehors : « sudo ufw status verbose », « sudo fail2ban-client status sshd »,
  et le réseau : « ipfs swarm peers | wc -l », « ss -tlnp », « sudo iftop », « sudo nethogs », « vnstat », « mtr <hôte> »
  (installés par install_sudo.sh).
TXT
[ "$APPLY" = 1 ] || { say ""; say "Rien n'a été modifié. Pour appliquer : sudo bash $0 --apply"; }
