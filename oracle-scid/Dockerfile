# Oracle SCID (S1.5) : Scid 4.7.4 du paquet Debian trixie, execute comme
# processus separe pour PRODUIRE des bases de test si4/si5 et relire leurs
# exports PGN. Outil GPL utilise comme oracle uniquement (MNT01, §20.11) :
# aucun code de Scid n'est lu, copie ni lie au coeur de GP-V.
FROM node:24.22.3-trixie-slim@sha256:4d00acb4bcc42c454c4eb801526f7ad7f772ea3bd4fd168c5cc2e384abcbb9d4
RUN apt-get update \
 && apt-get install -y --no-install-recommends scid xvfb xauth \
 && rm -rf /var/lib/apt/lists/*
RUN useradd -m -u 1003 scid
USER scid
WORKDIR /work
CMD ["sh", "-c", "ls /usr/games"]
