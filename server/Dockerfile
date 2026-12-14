# Service HTTP de GP-V (S3.9 ; DK01, DK04, FIN16). Contexte : racine du depot.
# Construction : Rust epingle (meme image que devenv), build verrouille.
FROM rust:1.100.0-trixie@sha256:e84068000361bf3d4a5ba2b7647f62893528b1eb9f847d7a23b493f5ce8ea254 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p gpv-server -p gpv-cli \
 && install -m 0755 target/release/gpv-server /gpv-server \
 && install -m 0755 target/release/gpv /gpv

# Execution : Debian minimale epinglee, sans chaine d'outils, compte non root.
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
# Etiquettes OCI (revue du 10 decembre 2026, DEVOPS-5) ; la version suit
# celle des crates ; la revision (commit) est posee a la publication.
ARG VERSION=0.1.0
LABEL org.opencontainers.image.title="GP-V server" \
      org.opencontainers.image.description="GP-V, the chess game database engine: HTTP/JSON service for one base" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0" \
      org.opencontainers.image.source="https://github.com/s-geffroy/gpv"
RUN useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin gpv \
 && mkdir -p /base /backups \
 && chown gpv:gpv /base /backups
COPY --from=build /gpv-server /usr/local/bin/gpv-server
# Commande d'administration (verify-backup, restore, stat, export-parquet...),
# lancee par `docker run --entrypoint gpv` sur une base que le serveur ne tient pas.
COPY --from=build /gpv /usr/local/bin/gpv
# Licences : GP-V et ses dependances liees au binaire (MNT01).
COPY LICENSE-MIT LICENSE-APACHE THIRD-PARTY-LICENSES.txt /usr/share/doc/gpv/
USER gpv
EXPOSE 8787
# Sonde de l'image elle-meme (DEVOPS-6) : GET /v1/ready en 3 s au plus,
# sans ecrire. Un compose peut la remplacer.
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
  CMD ["/usr/local/bin/gpv-server", "--probe"]
# Premier plan ; SIGTERM : plus d'ecriture nouvelle, requetes en cours terminees.
ENTRYPOINT ["/usr/local/bin/gpv-server"]
