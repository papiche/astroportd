'use strict';
// Dictionnaire en, écran m-visio.js.
export default {
"Sondage en cours…": "Probing…",
"Cause probable : ": "Likely cause: ",
"À faire : ": "To do: ",
"Diagnostiquer la station": "Diagnose the station",
"Ce navigateur ne sait pas faire de visio.": "This browser cannot do video calls.",
"Essai d'appel en cours (8 s au plus)…": "Call test running (8 s at most)…",
"Relais TURN joint : le son et l'image peuvent passer par une station, même entre deux réseaux fermés.": "TURN relay reached: sound and picture can go through a station, even between two closed networks.",
"STUN joint (appel direct possible), mais pas le relais TURN.": "STUN reached (direct call possible), but not the TURN relay.",
"Le relais attendu ne répond pas depuis ce réseau : le port UDP est filtré ou non redirigé.": "The expected relay does not answer from this network: the UDP port is filtered or not forwarded.",
"Aucun serveur de la station ne répond depuis ce réseau : UDP bloqué, ou port non redirigé sur la box.": "No station server answers from this network: UDP blocked, or port not forwarded on the router.",
"Erreurs du navigateur : {0}": "Browser errors: {0}",
"Cet essai éprouve le réseau de cet appareil. Depuis le Wi-Fi de la station tout paraît bon : refaites-le depuis un téléphone en 4G (Wi-Fi coupé) pour prouver l'accès depuis Internet.": "This test exercises this device's network. From the station's Wi-Fi everything looks fine: redo it from a phone on 4G (Wi-Fi off) to prove access from the Internet.",
"Tester depuis ce navigateur": "Test from this browser",
"Visio : STUN et TURN": "Video calls: STUN and TURN",
"Pour qu'un appel passe entre deux réseaux, la station sert de STUN (elle dit à chacun son adresse) et de relais TURN (elle porte le son et l'image quand rien d'autre ne passe). Un seul port UDP, le même numéro que l'interface web, doit être redirigé sur la box.": "For a call to go between two networks, the station acts as STUN (it tells each side its address) and as TURN relay (it carries sound and picture when nothing else goes through). A single UDP port, the same number as the web interface, must be forwarded on the router.",
"Interroger un STUN public (il voit l'adresse IP de la station)": "Query a public STUN (it sees the station's IP address)",
"Serveur supplémentaire (CGNAT, ou pour soulager la station) : option --ice-server « stun:hôte:3478 » ou « turn:hôte:3478|utilisateur|secret », ou ice_servers dans station.conf.": "Extra server (CGNAT, or to offload the station): option --ice-server “stun:host:3478” or “turn:host:3478|user|secret”, or ice_servers in station.conf.",
};
