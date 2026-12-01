#!/usr/bin/env bash
# setup_firewall.sh — règle le pare-feu (ufw) et fail2ban d'une station astroportd, et dit au Capitaine ce qu'il lui reste à faire.
#
#   sudo bash setup_firewall.sh [--apply] [--topology maison|gite|hotel] [--ssh-port N]... [--web] [--duniter] [--no-fail2ban] [--yes]
#
# Sans --apply, rien n'est modifié : le script montre l'état actuel, les règles qu'il poserait, celles déjà posées sur
# lesquelles il vous interrogera, et ce qu'il reste à faire (box ou hébergeur). Avec --apply, il pose ces règles.
#
# Topologie (demandée si --topology manque ; proposée d'après `topology` de station.conf, sinon déduite) :
#   maison   réseau local seulement : rien n'est ouvert à Internet (sauf SSH), rien à rediriger sur la box ;
#   gite     derrière une box : les ports de la station sont ouverts, et la liste des redirections de la box est donnée ;
#   hotel    machine louée, adresse publique : mêmes ouvertures, pas de box (pensez au pare-feu de l'hébergeur).
#
# Ce qu'il fait (seulement en --apply) :
#   1. ufw : entrée refusée par défaut, sortie permise ; il AJOUTE les règles recommandées, puis passe en revue celles qui
#      étaient déjà posées hors recommandation et demande, UNE PAR UNE, s'il faut la supprimer (Entrée = garder ; les règles
#      SSH ne sont jamais proposées ; avec --yes ou sans terminal, rien n'est supprimé) ;
#   2. SSH d'abord : le(s) port(s) de sshd et celui de la session en cours sont permis avant d'activer ufw (pas de portes
#      fermées derrière soi) ; --ssh-port ajoute un port ;
#   3. ouvre (gîte, hôtel) ou permet depuis le réseau local seulement (maison) :
#        4001 tcp+udp      Kubo, réseau IPFS des stations (si kubo est installé)
#        4101-4110 tcp     astroportd, maillage P2P (4102… : utile seulement à la marraine d'une UPlanet ajoutée)
#        8090 udp          astroportd, visio (STUN et relais d'appel) ; et le port d'une UPlanet ajoutée ouverte au
#                          réseau (une UPlanet en boucle locale, 127.0.0.1:8091…, n'a besoin d'aucune règle)
#        80, 443 tcp       seulement avec --web, ou si quelque chose y écoute (Nginx Proxy Manager)
#        30333 tcp+udp     seulement avec --duniter (miroir Duniter v2s)
#      et, toujours depuis le réseau local seulement : 8090/tcp (l'interface d'astroportd, derrière un proxy d'une autre
#      machine ou dans Docker), plus le port de chaque UPlanet ajoutée (`plane-setup add` : 8091…) qui écoute déjà ;
#   4. écrit la topologie choisie dans station.conf (`topology = …`) ;
#   5. fail2ban : bannit une heure l'adresse qui rate 5 fois sa connexion SSH en 10 minutes (réseaux locaux exemptés).
#
# Jamais ouverts à Internet : 5001 (API IPFS : donne la main sur le nœud), 8080 (passerelle IPFS), 12345, 54321, 7777.
# Ils sont atteints par le proxy (443) ou depuis le réseau local.
#
# ufw ne ferme pas la box : les redirections de ports (étape à la main) sont affichées en fin de script.

set -euo pipefail

APPLY=0; WEB=0; DUNITER=0; F2B=1; YES=0; TOPOLOGY=""
SSH_PORTS=()

say()  { printf '%s\n' "$*"; }
warn() { printf '⚠  %s\n' "$*" >&2; }
die()  { printf '✘ %s\n' "$*" >&2; exit 1; }
usage() { sed -n '2,34p' "$0" | sed 's/^# \{0,1\}//'; }

# maison | gîte | gite | hôtel | hotel → maison | gite | hotel (vide si inconnu)
norm_topology() {
  case "$1" in
    maison) echo maison ;;
    gite|gîte) echo gite ;;
    hotel|hôtel) echo hotel ;;
    *) echo "" ;;
  esac
}

while [ $# -gt 0 ]; do
  case "$1" in
    --apply)        APPLY=1 ;;
    --topology)     shift; TOPOLOGY="$(norm_topology "${1:?--topology attend maison, gite ou hotel}")"; [ -n "$TOPOLOGY" ] || die "--topology : maison, gite ou hotel" ;;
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

# Question dont la réponse par défaut est NON, et qui ne se pose jamais seule : avec --yes ou sans terminal, c'est non.
ask_no() { # question
  [ "$YES" = 1 ] && return 1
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

say "════════════════════════════════════════════════════════════════════"
say "  Pare-feu de la station $(hostname)  ($([ "$APPLY" = 1 ] && echo "application" || echo "plan : rien n'est modifié, ajoutez --apply"))"
say "════════════════════════════════════════════════════════════════════"

# --- 1. Topologie -------------------------------------------------------------------------------------------------
TARGET="${SUDO_USER:-root}"
THOME="$(getent passwd "$TARGET" | cut -d: -f6)"
CONF="${THOME:-/root}/.zen/astroportd/station.conf"
DECLARED=""
[ -r "$CONF" ] && DECLARED="$(norm_topology "$(awk -F' *= *' '$1 == "topology" {v = $2} END {print v}' "$CONF")")"
# Adresse IPv4 publique portée par la machine elle-même : machine louée (hôtel). L'IPv6 ne dit rien (les box en donnent).
if ip -4 -o addr show scope global 2>/dev/null | awk '{print $4}' | grep -vqE '^(10\.|192\.168\.|172\.(1[6-9]|2[0-9]|3[01])\.|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.|169\.254\.)'; then
  INFERRED=hotel
elif listening 443 tcp; then
  INFERRED=gite
else
  INFERRED=maison
fi
if [ -z "$TOPOLOGY" ]; then
  DEFAULT="${DECLARED:-$INFERRED}"
  if [ "$YES" = 1 ] || [ ! -r /dev/tty ]; then
    TOPOLOGY="$DEFAULT"
  else
    say ""
    say "  Topologie de la station :"
    say "    maison  réseau local seulement : rien n'est ouvert à Internet"
    say "    gite    chez vous, derrière une box : les ports se redirigent"
    say "    hotel   machine louée, adresse publique (centre de données)"
    while [ -z "$TOPOLOGY" ]; do
      printf '  Votre choix [%s] : ' "$DEFAULT" > /dev/tty
      a=""; read -r a < /dev/tty || a=""
      TOPOLOGY="$(norm_topology "${a:-$DEFAULT}")"
      [ -n "$TOPOLOGY" ] || say "  maison, gite ou hotel."
    done
  fi
fi
say ""
say "▶ Topologie : $TOPOLOGY$([ -n "$DECLARED" ] && [ "$DECLARED" != "$TOPOLOGY" ] && echo "  (station.conf disait $DECLARED : mis à jour avec --apply)")$([ -z "$DECLARED" ] && [ -f "$CONF" ] && echo "  (écrite dans station.conf avec --apply)")"

# --- 2. Ports SSH à ne jamais fermer ------------------------------------------------------------------------------
if command -v sshd >/dev/null 2>&1; then
  while read -r p; do [ -n "$p" ] && SSH_PORTS+=("$p"); done < <(sshd -T 2>/dev/null | awk '$1=="port"{print $2}')
fi
[ -n "${SSH_CONNECTION:-}" ] && SSH_PORTS+=("$(awk '{print $4}' <<< "$SSH_CONNECTION")")
[ ${#SSH_PORTS[@]} -gt 0 ] || SSH_PORTS=(22)
mapfile -t SSH_PORTS < <(printf '%s\n' "${SSH_PORTS[@]}" | sort -un)

# --- 3. Les règles voulues ----------------------------------------------------------------------------------------
# NET : ouvertes à Internet ; LAN : permises depuis le réseau local seulement. Format "port/proto|commentaire".
NET=(); LAN=()
for p in "${SSH_PORTS[@]}"; do NET+=("$p/tcp|SSH administration"); done
STATION=()
if command -v ipfs >/dev/null 2>&1 || listening 4001 tcp; then
  STATION+=("4001/tcp|Kubo P2P" "4001/udp|Kubo P2P (QUIC)")
fi
# Interfaces d'astroportd : 8090 (ORIGIN), plus le port de chaque UPlanet ajoutée qui écoute déjà sur le réseau (8091…).
# Une UPlanet en boucle locale (127.0.0.1, ::1) n'a besoin d'aucune règle : ORIGIN la sert de l'intérieur et la station
# joint elle-même sa marraine. La visio de chaque plan ouvert passe en UDP sur le même numéro.
UI_PORTS=(8090)
while read -r p; do [ -n "$p" ] && UI_PORTS+=("$p"); done < <(ss -H -lntp 2>/dev/null | awk '/"astroportd"/ && $4 !~ /^(127\.|\[::1\]|::1:)/ {n = split($4, a, ":"); if (a[n] >= 8090 && a[n] < 8190) print a[n]}')
mapfile -t UI_PORTS < <(printf '%s\n' "${UI_PORTS[@]}" | sort -un)
STATION+=("4101:4110/tcp|astroportd maillage P2P")
for p in "${UI_PORTS[@]}"; do STATION+=("$p/udp|astroportd visio STUN/TURN"); done
if [ "$WEB" = 1 ] || listening 80 tcp || listening 443 tcp; then
  STATION+=("80/tcp|HTTP (proxy)" "443/tcp|HTTPS (proxy)")
fi
if [ "$DUNITER" = 1 ]; then STATION+=("30333/tcp|Duniter v2s P2P" "30333/udp|Duniter v2s P2P (libp2p)"); fi
if [ "$TOPOLOGY" = maison ]; then LAN+=("${STATION[@]}"); else NET+=("${STATION[@]}"); fi
for p in "${UI_PORTS[@]}"; do LAN+=("$p/tcp|astroportd interface (réseau local)"); done
LAN_RANGES=(192.168.0.0/16 10.0.0.0/8 172.16.0.0/12 fe80::/10 fc00::/7)

# Règles ufw déjà posées qui ne sont pas recommandées (jamais SSH) : une ligne "numéro|règle affichée par ufw".
extra_rules() {
  local -A wanted=()
  local r net line num to from port re
  for r in "${NET[@]}"; do wanted["${r%%|*}|Anywhere"]=1; done
  for r in "${LAN[@]}"; do for net in "${LAN_RANGES[@]}"; do wanted["${r%%|*}|$net"]=1; done; done
  re='^\[ *([0-9]+)\] (.*[^ ]) +(ALLOW|DENY|REJECT|LIMIT)( IN| OUT| FWD)? +([^#]*[^# ])( +#.*)?$'
  ufw status numbered 2>/dev/null | while IFS= read -r line; do
    [[ $line =~ $re ]] || continue
    num="${BASH_REMATCH[1]}"; to="${BASH_REMATCH[2]% (v6)}"; from="${BASH_REMATCH[5]% (v6)}"
    port="${to%% *}"; port="${port%/*}"
    [[ " ${SSH_PORTS[*]} " == *" $port "* || $to == OpenSSH* ]] && continue
    [ "${BASH_REMATCH[3]}" = ALLOW ] && [ -n "${wanted["$to|$from"]:-}" ] && continue
    printf '%s|%s\n' "$num" "$(sed -E 's/^\[ *[0-9]+\] //; s/ +/ /g' <<< "$line")"
  done
}

# --- 4. État actuel -----------------------------------------------------------------------------------------------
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

# --- 5. Plan ------------------------------------------------------------------------------------------------------
say ""
say "▶ Règles ufw recommandées (ajoutées)"
for r in "${NET[@]}"; do say "  ouvrir ${r%%|*}   ${r#*|}"; done
for r in "${LAN[@]}"; do say "  depuis le réseau local ${r%%|*}   ${r#*|}"; done
say "  fail2ban : $([ "$F2B" = 1 ] && echo "oui (SSH, ports ${SSH_PORTS[*]})" || echo "non (--no-fail2ban)")"
if [ "$APPLY" = 0 ] && command -v ufw >/dev/null 2>&1; then
  mapfile -t EXTRA < <(extra_rules)
  if [ ${#EXTRA[@]} -gt 0 ]; then
    say ""
    say "▶ Règles déjà posées hors recommandation (avec --apply, une question pour chacune ; Entrée = garder)"
    for e in "${EXTRA[@]}"; do say "  ${e#*|}"; done
  fi
fi

# --- 6. Application -----------------------------------------------------------------------------------------------
if [ "$APPLY" = 1 ]; then
  say ""
  say "▶ Application"
  if ! command -v ufw >/dev/null 2>&1; then install_pkg ufw || die "installez ufw vous-même (installation impossible)"; fi
  if [ -f /etc/default/ufw ]; then sed -i 's/^IPV6=no/IPV6=yes/' /etc/default/ufw; fi
  systemctl enable ufw >/dev/null 2>&1 || true

  # SSH avant tout : si ufw s'active sans lui, la session ouverte reste mais la suivante est refusée.
  for r in "${NET[@]}"; do ufw allow "${r%%|*}" comment "${r#*|}" >/dev/null && say "  ✔ ${r%%|*}  ${r#*|}"; done
  for r in "${LAN[@]}"; do
    spec="${r%%|*}"
    for net in "${LAN_RANGES[@]}"; do ufw allow from "$net" to any port "${spec%/*}" proto "${spec#*/}" comment "${r#*|}" >/dev/null; done
    say "  ✔ $spec depuis le réseau local  ${r#*|}"
  done

  # Revue des règles déjà posées, après les ajouts (ufw renumérote en ajoutant) ; suppression du plus grand numéro au plus
  # petit pour que les numéros restants ne bougent pas.
  mapfile -t EXTRA < <(extra_rules)
  if [ ${#EXTRA[@]} -gt 0 ]; then
    say ""
    if [ "$YES" = 1 ] || [ ! -r /dev/tty ]; then
      say "  Règles déjà posées hors recommandation, gardées (pas de question possible avec --yes ou sans terminal) :"
      for e in "${EXTRA[@]}"; do say "    ${e#*|}"; done
    else
      say "  Règles déjà posées hors recommandation : supprimer chacune ? (Entrée = garder)"
      DEL=()
      for e in "${EXTRA[@]}"; do ask_no "    ${e#*|}  → supprimer ?" && DEL+=("$e"); done
      if [ ${#DEL[@]} -gt 0 ]; then
        while IFS= read -r e; do
          ufw --force delete "${e%%|*}" >/dev/null && say "  ✘ supprimée : ${e#*|}"
        done < <(printf '%s\n' "${DEL[@]}" | sort -t'|' -k1,1 -rn)
      fi
    fi
  fi

  ufw default deny incoming >/dev/null
  ufw default allow outgoing >/dev/null
  if ufw status | head -n 1 | grep -qiE 'inactive|inactif'; then
    ufw --force enable >/dev/null && say "  ✔ ufw activé"
  else
    ufw reload >/dev/null && say "  ✔ ufw déjà actif : règles rechargées"
  fi

  # Topologie dans station.conf, écrite au nom du Capitaine (le fichier reste à lui).
  if [ -f "$CONF" ] && [ "$DECLARED" != "$TOPOLOGY" ]; then
    if grep -q '^topology *=' "$CONF"; then
      sudo -u "$TARGET" sed -i "s/^topology *=.*/topology = $TOPOLOGY/" "$CONF"
    else
      printf 'topology = %s\n' "$TOPOLOGY" | sudo -u "$TARGET" tee -a "$CONF" >/dev/null
    fi
    say "  ✔ station.conf : topology = $TOPOLOGY (pris en compte au prochain redémarrage d'astroportd)"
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

# --- 7. Ce que le Capitaine doit faire ----------------------------------------------------------------------------
say ""
case "$TOPOLOGY" in
  maison)
    say "▶ Maison : rien à faire sur la box"
    cat <<TXT
  Ne redirigez aucun port : la station joint les autres par le maillage (relais et « hole punching ») et ses membres
  l'utilisent depuis le réseau local. Pour l'ouvrir à Internet plus tard : relancez avec --topology gite.
TXT
    ;;
  gite)
    say "▶ Gîte : à faire par le Capitaine sur la box (ufw ne la touche pas)"
    cat <<TXT
  « Redirections de ports », vers l'adresse locale de cette machine :
    4001  TCP et UDP     Kubo : sans lui, les autres stations ne joignent pas votre contenu IPFS
    4101  TCP           astroportd : maillage P2P entre stations
    4102… TCP           seulement si cette station est la marraine d'une UPlanet ajoutée (elle accueille ses stations) ;
                        une station qui a seulement rejoint une UPlanet n'a rien à rediriger pour elle
    ${UI_PORTS[*]}  UDP      astroportd : visio (appels vidéo hors du réseau local ; une UPlanet en boucle locale n'en a pas)
    80 et 443  TCP      seulement si cette station sert un site (Nginx Proxy Manager) ; sinon ne rien rediriger
    SSH : redirigez un port WAN élevé (par exemple 2222) vers le 22 de la machine, pas le 22 lui-même.
  Ne redirigez JAMAIS : 5001 (API IPFS), 8080, 12345, 54321, 7777. Ils passent par le proxy (443).
  Une adresse IP fixe locale (réservation DHCP dans la box) évite que les redirections pointent vers une autre machine.
  Contrôler depuis l'extérieur (un téléphone en 4G) : « nc -vz <adresse publique> 4001 » doit répondre « succeeded ».
TXT
    ;;
  hotel)
    say "▶ Hôtel : pas de box"
    cat <<TXT
  Si l'hébergeur a son propre pare-feu (panneau du fournisseur), ouvrez-y les mêmes ports que ci-dessus.
  Ne laissez JAMAIS passer : 5001 (API IPFS), 8080, 12345, 54321, 7777. Ils passent par le proxy (443).
  Contrôler depuis une autre machine : « nc -vz <adresse publique> 4101 » doit répondre « succeeded ».
TXT
    ;;
esac
cat <<TXT
  Contrôler : « sudo ufw status verbose », « sudo fail2ban-client status sshd »,
  et le réseau : « ipfs swarm peers | wc -l », « ss -tlnp », « sudo iftop », « sudo nethogs », « vnstat », « mtr <hôte> »
  (installés par install_sudo.sh).
TXT
[ "$APPLY" = 1 ] || { say ""; say "Rien n'a été modifié. Pour appliquer : sudo bash $0 --apply"; }
