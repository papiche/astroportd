'use strict';
// Cœur WebRTC partagé : la visio entre membres (m-call.js) et l'accueil des visiteurs (hello-live.js, côté visiteur, et
// m-hello.js, côté accompagnant). Une seule façon de choisir les serveurs de traversée et de faire la poignée de main : chaque
// côté rassemble ses adresses avant d'envoyer (2,5 s au plus), puis la station transmet l'offre ou la réponse complète.
export const ICE_MS = 2500;

// Serveurs de traversée, d'après la réponse de la station `{ stun_port, turn: { username, credential }, servers }` : son STUN, son
// relais (identifiants bornés par la station) et les serveurs déclarés par le Capitaine ; `extra` : un relais de plus.
export function servers(r, host, extra) {
  const at = `${host}:${r?.stun_port}`;
  return [...(r?.stun_port ? [{ urls: `stun:${at}` }] : []),
    ...(r?.stun_port && r.turn ? [{ urls: `turn:${at}?transport=udp`, username: r.turn.username, credential: r.turn.credential }] : []),
    ...(r?.servers || []).map(u => (typeof u === 'string' ? { urls: u } : u)), ...(extra ? [extra] : [])];
}

export const gathered = (pc, ms = ICE_MS) => new Promise(ok => {
  if (pc.iceGatheringState === 'complete') return ok();
  const t = setTimeout(ok, ms);
  pc.addEventListener('icegatheringstatechange', () => { if (pc.iceGatheringState === 'complete') { clearTimeout(t); ok(); } });
});

// Offre complète (adresses rassemblées) : la description de session à envoyer.
export async function offer(pc) {
  await pc.setLocalDescription(await pc.createOffer());
  await gathered(pc);
  return pc.localDescription.sdp;
}

// Réponse complète à une offre reçue.
export async function answer(pc, sdp) {
  await pc.setRemoteDescription({ type: 'offer', sdp });
  await pc.setLocalDescription(await pc.createAnswer());
  await gathered(pc);
  return pc.localDescription.sdp;
}
