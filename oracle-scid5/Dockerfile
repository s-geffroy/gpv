# syntax=docker/dockerfile:1.7
# Oracle SCID 5 (S1.5b) : binaire officiel Scid 5.2 (SourceForge, 2026-03),
# execute comme processus separe pour PRODUIRE des bases de test si5 et
# relire leurs exports PGN. Outil GPL utilise comme oracle uniquement
# (MNT01, §20.11) : aucun code de Scid (C++ ou Tcl) n'est lu, copie ni lie
# au coeur de GP-V. L'archive est verifiee par son SHA-256 ; SHA-1 et MD5
# publies par SourceForge verifies a l'acquisition (2026-12-03).
# Usage (work/scid5 monte sur /work, aucun reseau) :
#   docker run --rm --network none -v "$PWD/work/scid5:/work" gp-v-scid5 scid5 /opt/gpv/mk.tcl db/BASE in/BASE.pgn   (base si5)
#   docker run --rm --network none -v "$PWD/work/scid5:/work" gp-v-scid5 scid5 /opt/gpv/exp.tcl db/BASE db/BASE.scid.pgn
# `sc_base create SCID5` cree du si5 ; le scidpgn.tcl fourni n'ouvre que le si4.
FROM node:24.22.3-trixie-slim@sha256:4d00acb4bcc42c454c4eb801526f7ad7f772ea3bd4fd168c5cc2e384abcbb9d4
RUN apt-get update \
 && apt-get install -y --no-install-recommends libx11-6 libxau6 libxdmcp6 libxcb1 zlib1g xvfb xauth \
 && rm -rf /var/lib/apt/lists/*
ADD --checksum=sha256:9fff74b5f4a84774342d2874f056f4e95b1085d7e7a3060fb4142127f9cf7a98 \
    https://downloads.sourceforge.net/project/scid/Scid/Scid%205.2/scid-v5.2.202603_linux_x64.tar.gz /tmp/scid.tar.gz
RUN tar xzf /tmp/scid.tar.gz -C /opt && rm /tmp/scid.tar.gz \
 && ln -s /opt/scid_linux/scid/scid /usr/local/bin/scid5
ENV TCL_LIBRARY=/opt/scid_linux/lib/tcl9.0
COPY mk.tcl exp.tcl /opt/gpv/
RUN chmod 0755 /opt/gpv && chmod 0644 /opt/gpv/*.tcl
RUN useradd -m -u 1003 scid
USER scid
WORKDIR /work
CMD ["sh", "-c", "ls /opt/scid_linux/scid/scripts"]
