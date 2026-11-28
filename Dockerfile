# Image d'astroportd : une station qui tourne dans un conteneur (VPS, NAS, Pi sous Docker).
#
#   docker build -t astroportd .
#   docker compose up -d            # voir docker-compose.yml
#
# Les données (clés, base, blobs) vivent dans le volume /data : sans lui, la station perd son identité à chaque recréation.
FROM rust:1.94-slim-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends build-essential cmake pkg-config ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p astroportd

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates ffmpeg \
    && rm -rf /var/lib/apt/lists/* && useradd --create-home --home-dir /data --uid 1000 astro
COPY --from=build /src/target/release/astroportd /usr/local/bin/astroportd
USER astro
ENV HOME=/data
VOLUME /data
# Interface web, relais Nostr, WebDAV : un seul port (8090 derrière un proxy, 443 avec certificat).
# STUN/TURN écoutent en UDP sur le même numéro ; libp2p sur 4101.
EXPOSE 8090/tcp 8090/udp 4101/tcp
HEALTHCHECK --interval=60s --timeout=5s --start-period=30s CMD ["astroportd", "doctor", "--db", "/data/.zen/astroportd/uplanet.db"]
ENTRYPOINT ["astroportd"]
CMD ["serve"]
