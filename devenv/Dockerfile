# Environnement de developpement du coeur Rust (aucun runtime sur l'hote).
# Toolchain epinglee : memes images que le banc oracle S0.
FROM node:24.22.3-trixie-slim@sha256:4d00acb4bcc42c454c4eb801526f7ad7f772ea3bd4fd168c5cc2e384abcbb9d4 AS node
FROM rust:1.100.0-trixie@sha256:e84068000361bf3d4a5ba2b7647f62893528b1eb9f847d7a23b493f5ce8ea254
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
 && rustup component add clippy rustfmt \
 && useradd -m -u 1003 dev \
 && mkdir -p /cargo /data /restore /contract && chown dev:dev /cargo /data /restore /contract
# Wheels of the Python binding (S3.8, AAPI08); C toolchain for the ABI
# acceptance (gcc, AddressSanitizer) is already in the image.
# Windows x64 artifacts (DLL, static library, wheel) are cross-built
# with mingw-w64; they are built here, not run (no Windows in this image).
RUN apt-get update && apt-get install -y --no-install-recommends gcc-mingw-w64-x86-64 \
 && rm -rf /var/lib/apt/lists/* \
 && rustup target add x86_64-pc-windows-gnu
RUN CARGO_HOME=/tmp/cargo-maturin cargo install maturin --version 1.16.0 --locked --root /usr/local \
 && rm -rf /tmp/cargo-maturin
# Porte G3, clients (SDK01, SDK04, SDK13) :
# - python3-venv, pour installer a la recette le validateur OpenAPI
#   epingle par empreintes (tests/http/openapi-requirements.txt) ;
# - chromium sans tete, navigateur reel du client TypeScript ;
# - PowerShell 7.7.0 pour Linux, archive verifiee par son empreinte.
RUN apt-get update && apt-get install -y --no-install-recommends python3-venv python3-pip chromium \
 && rm -rf /var/lib/apt/lists/*
ARG PWSH_SHA256=c89d9c682d2c403dfe726f3df948e359675235a5bd6fab535776de69729ca0cb
RUN curl -fsSL -o /tmp/pwsh.tgz https://github.com/PowerShell/PowerShell/releases/download/v7.7.0/powershell-7.7.0-linux-x64.tar.gz \
 && echo "${PWSH_SHA256}  /tmp/pwsh.tgz" | sha256sum -c - \
 && mkdir -p /opt/pwsh && tar xzf /tmp/pwsh.tgz -C /opt/pwsh && rm /tmp/pwsh.tgz \
 && chmod +x /opt/pwsh/pwsh && ln -s /opt/pwsh/pwsh /usr/local/bin/pwsh
# Temoin pgn-extract (docs/BANCS-PROTOCOLE.md par. 8) : paquet Debian,
# execute en processus separe, jamais lie a GP-V.
RUN apt-get update && apt-get install -y --no-install-recommends pgn-extract \
 && rm -rf /var/lib/apt/lists/*
# Publication (review 2026-12-10, action 7):
# - cargo-audit, to check Cargo.lock against the RustSec advisories
#   (TEST-2);
# - Zig for maturin --zig: wheels for manylinux_2_28 (DEVOPS-2).
RUN CARGO_HOME=/tmp/cargo-audit cargo install cargo-audit --version 0.23.0 --locked --root /usr/local \
 && rm -rf /tmp/cargo-audit
COPY zig-requirements.txt /tmp/zig-requirements.txt
RUN python3 -m venv /opt/ziglang \
 && /opt/ziglang/bin/pip install --no-cache-dir --require-hashes -r /tmp/zig-requirements.txt \
 && ln -s "$(/opt/ziglang/bin/python -c 'import ziglang, os; print(os.path.join(os.path.dirname(ziglang.__file__), "zig"))')" /usr/local/bin/zig \
 && rm /tmp/zig-requirements.txt \
 && zig version
ENV CARGO_HOME=/cargo CARGO_TARGET_DIR=/work/target
USER dev
WORKDIR /work
CMD ["cargo", "--version"]
