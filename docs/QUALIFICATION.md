# GP-V — matrice de qualification et inventaire des licences (SDK14, FIN18)

6 décembre 2026, porte G3. Chaque composant est qualifié à part (FIN18) : un statut ne vaut que pour la ligne où il est écrit, avec sa preuve.

## 1. Matrice composant × runtime × système × serveur

| Composant | Runtime / cible | Système | Serveur | Statut | Preuve |
|---|---|---|---|---|---|
| Moteur (`gpv-core`) | Rust 1.100, x86_64-unknown-linux-gnu | Debian trixie (conteneur), Ubuntu hôte | — | qualifié | `cargo test --workspace` (200 tests au 14 décembre 2026), fuzzing (`crates/gpv-core/tests/fuzz_parsers.rs`, 200 000 entrées par cible en release ; `fuzz_store.rs`, fichiers d'une base abîmés puis rescellés, environ 45 000 essais) |
| CLI `gpv` | idem | idem | — | qualifié | recettes S1–S3, PGN Mentor |
| ABI C 0.2 (`libgpv.so`, `libgpv.a`) | C11, gcc, ASan et LSan | Linux x86-64 | — | qualifié | `tests/abi/run.sh` |
| ABI C (`gpv.dll`) | mingw-w64, x86_64-pc-windows-gnu | Windows x64 | — | **construite, non exécutée** | liens vérifiés ; exécution en G4 |
| Python natif (`gpv`, abi3) | CPython ≥ 3.10, roue `manylinux_2_34` | Linux x86-64 | — | qualifié (CPython 3.13 du conteneur) | `tests/python/run.sh` |
| Python natif | roue `win_amd64` | Windows x64 | — | **construite, non exécutée** | G4 |
| Service `gpv-server` | binaire release dans le conteneur de dév. | Linux x86-64 | 127.0.0.1 (recette) | qualifié | `tests/http/run.sh` ; description OpenAPI 3.1 conforme (`openapi-spec-validator` 0.9.0, épinglé par empreintes) |
| Service Docker `gp-v-server:1` | image Debian trixie-slim, non root (uid 10001) | Ubuntu x86-64, Docker Engine | `http://gpv:8787`, puis TLS par un proxy inverse | qualifié | `gpv-server --selftest`, PGN Mentor importé ; sauvegarde en ligne, restauration dans un volume neuf et comparaison (DK05, 6 décembre 2026) ; compaction du service ; suite contractuelle et import interrompu par un redémarrage contre l'image |
| Client HTTP Python (`gpv.connect`) | CPython 3.13, urllib | Linux | `gpv-server` | qualifié | `tests/http/test_client.py` (parité avec `gpv.open`) |
| Client TS/JS (`gpv-client`) | Node 24, ESM | Linux | `gpv-server` | qualifié | `clients/ts/test` (3 tests) |
| Client TS/JS | Chromium 156 sans tête (Debian trixie), ESM compilé, CORS | Linux x86-64 | `gpv-server` autorisant l'origine de la page | qualifié (Chromium seul ; Firefox et Safari non testés) | `tests/http/browser/` dans `tests/http/run.sh` (17 contrôles, refus CORS compris) |
| Exemple cURL | bash, curl | Linux | `gpv-server` | qualifié | recette HTTP |
| Exemple C (libcurl) | gcc `-Werror`, libcurl | Linux | `gpv-server` | qualifié | recette HTTP |
| Exemple PowerShell | PowerShell 7.7.0 pour Linux | Linux x86-64 | `gpv-server` | qualifié (Windows PowerShell 5.1 non testé) | `tests/http/run.sh`, avec `[UInt64]::Parse` d'un compteur |
| Client HTTP Rust (SDK03) | — | — | — | hors V0 | une application Rust utilise la bibliothèque ou l'OpenAPI |
| Go, Java, C# (SDK11) | — | — | — | V1 | RFC-02 |

Fonctions non offertes par HTTP, et signalées comme telles par les clients (`UnsupportedError`) : paquets, deltas, export de toutes les lignes en une réponse (`all`).

## 2. Inventaire des licences

GP-V est sous `MIT OR Apache-2.0`. Aucune dépendance livrée n'impose de copyleft. Le seul crate sous triple licence avec option LGPL (`r-efi`) est pris sous MIT ou Apache-2.0. Les témoins et oracles ne servent qu'en processus séparés, et ne sont pas livrés : Scid (GPL 2), CQLi 1.0.8 (BSD-3), chess.js (BSD-2), GTP 0.2.0. Outils de recette, jamais livrés : `openapi-spec-validator` 0.9.0 et ses 19 dépendances (MIT, BSD, Apache-2.0 ou PSF ; `tests/http/openapi-requirements.txt`), Chromium (BSD-3 et autres, paquet Debian), PowerShell 7.7.0 (MIT).

**npm** (développement seulement, rien n'est livré au runtime) : `typescript` 7.0.2 et ses binaires de plateforme, Apache-2.0. Le paquet `gpv-client` n'a aucune dépendance d'exécution.

**Images Docker.** Construction : `rust:1.100.0-trixie` (épinglée par empreinte), qui n'est pas livrée. Exécution : `debian:trixie-slim` (paquets Debian sous leurs licences libres), plus le binaire `gpv-server`.

**Données embarquées.** `lichess-org/chess-openings`, CC0-1.0, commit `48a8c0e` (`crates/gpv-core/data/openings/SOURCE.md`).

**Crates Rust** atteints par les membres du workspace (dépendances normales et de construction, `Cargo.lock`, 15 décembre 2026) : 156 crates, dont `fs4` et sa version de `windows-sys`, sous Windows seulement (espace libre d'un disque). La liste et les textes de licence de chaque paquet sont dans `THIRD-PARTY-LICENSES.txt`, régénéré par `python3 -I tools/licenses.py` (revue du 10 décembre 2026, FON-C5) ; l'image du serveur le porte dans `/usr/share/doc/gpv/`.

- Cinq paquets ne contiennent pas de fichier de licence (cozy-chess, cozy-chess-types, flatbuffers, r-efi en deux versions) : le fichier renvoie au texte standard de leur licence déclarée.
- `zstd-sys` lie le code C de Zstandard (BSD-3-Clause, et BSD-2-Clause pour les décodeurs anciens).
- `chrono`, atteint par arrow, est signalé non maintenu par RustSec (RUSTSEC-2026-0543), sans version de remplacement.

| Crate | Version | Licence |
|---|---|---|
| ahash | 0.8.17 | MIT OR Apache-2.0 |
| android_system_properties | 0.1.7 | MIT OR Apache-2.0 |
| arrow-array | 60.2.0 | Apache-2.0 AND MIT |
| arrow-buffer | 60.2.0 | Apache-2.0 |
| arrow-cmp | 60.2.0 | Apache-2.0 |
| arrow-data | 60.2.0 | Apache-2.0 |
| arrow-ipc | 60.2.0 | Apache-2.0 |
| arrow-schema | 60.2.0 | Apache-2.0 |
| arrow-select | 60.2.0 | Apache-2.0 |
| atomic-waker | 1.1.2 | Apache-2.0 OR MIT |
| autocfg | 1.5.1 | Apache-2.0 OR MIT |
| axum | 0.8.9 | MIT |
| axum-core | 0.5.6 | MIT |
| base64 | 0.23.1 | MIT OR Apache-2.0 |
| bitflags | 2.13.2 | MIT OR Apache-2.0 |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 |
| block-buffer | 0.12.2 | MIT OR Apache-2.0 |
| bumpalo | 3.20.4 | MIT OR Apache-2.0 |
| bytes | 1.12.2 | MIT |
| cc | 1.13.0 | MIT OR Apache-2.0 |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 |
| chrono | 0.4.45 | MIT OR Apache-2.0 |
| const-random | 0.1.20 | MIT OR Apache-2.0 |
| const-random-macro | 0.1.18 | MIT OR Apache-2.0 |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 |
| cozy-chess | 0.3.4 | MIT |
| cozy-chess-types | 0.2.2 | MIT |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 |
| cpufeatures | 0.3.2 | MIT OR Apache-2.0 |
| crunchy | 0.2.4 | MIT |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 |
| crypto-common | 0.2.2 | MIT OR Apache-2.0 |
| curve25519-dalek | 5.1.0 | BSD-3-Clause |
| curve25519-dalek-derive | 0.1.1 | MIT/Apache-2.0 |
| digest | 0.10.7 | MIT OR Apache-2.0 |
| digest | 0.11.3 | MIT OR Apache-2.0 |
| ed25519 | 3.0.0 | Apache-2.0 OR MIT |
| ed25519-dalek | 3.0.0 | BSD-3-Clause |
| errno | 0.3.15 | MIT OR Apache-2.0 |
| fiat-crypto | 0.3.0 | MIT OR Apache-2.0 OR BSD-1-Clause |
| find-msvc-tools | 0.1.17 | MIT OR Apache-2.0 |
| flatbuffers | 25.12.19 | Apache-2.0 |
| form_urlencoded | 1.2.3 | MIT OR Apache-2.0 |
| fs4 | 1.1.1 | MIT OR Apache-2.0 |
| futures-core | 0.3.34 | MIT OR Apache-2.0 |
| futures-task | 0.3.34 | MIT OR Apache-2.0 |
| futures-util | 0.3.34 | MIT OR Apache-2.0 |
| generic-array | 0.14.7 | MIT |
| getrandom | 0.3.4 | MIT OR Apache-2.0 |
| getrandom | 0.4.4 | MIT OR Apache-2.0 |
| half | 2.7.1 | MIT OR Apache-2.0 |
| hashbrown | 0.17.2 | MIT OR Apache-2.0 |
| heck | 0.5.0 | MIT OR Apache-2.0 |
| http | 1.6.0 | MIT OR Apache-2.0 |
| http-body | 1.1.0 | MIT |
| http-body-util | 0.1.5 | MIT |
| httparse | 1.10.1 | MIT OR Apache-2.0 |
| httpdate | 1.0.3 | MIT OR Apache-2.0 |
| hybrid-array | 0.4.16 | MIT OR Apache-2.0 |
| hyper | 1.13.0 | MIT |
| hyper-util | 0.1.21 | MIT |
| iana-time-zone | 0.1.65 | MIT OR Apache-2.0 |
| iana-time-zone-haiku | 0.1.2 | MIT OR Apache-2.0 |
| itoa | 1.0.19 | MIT OR Apache-2.0 |
| jobserver | 0.1.35 | MIT OR Apache-2.0 |
| js-sys | 0.3.107 | MIT OR Apache-2.0 |
| libc | 0.2.191 | MIT OR Apache-2.0 |
| libm | 0.2.16 | MIT |
| linux-raw-sys | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| log | 0.4.35 | MIT OR Apache-2.0 |
| matchit | 0.8.4 | MIT AND BSD-3-Clause |
| memchr | 2.8.3 | Unlicense OR MIT |
| mime | 0.3.18 | MIT OR Apache-2.0 |
| mio | 1.2.5 | MIT |
| num-bigint | 0.5.1 | MIT OR Apache-2.0 |
| num-complex | 0.4.6 | MIT OR Apache-2.0 |
| num-integer | 0.1.47 | MIT OR Apache-2.0 |
| num-traits | 0.2.19 | MIT OR Apache-2.0 |
| once_cell | 1.21.4 | MIT OR Apache-2.0 |
| parquet | 60.2.0 | Apache-2.0 |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 |
| pin-project-lite | 0.2.19 | Apache-2.0 OR MIT |
| pkg-config | 0.3.34 | MIT OR Apache-2.0 |
| portable-atomic | 1.15.0 | Apache-2.0 OR MIT |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 |
| pyo3 | 0.30.1 | MIT OR Apache-2.0 |
| pyo3-build-config | 0.30.1 | MIT OR Apache-2.0 |
| pyo3-ffi | 0.30.1 | MIT OR Apache-2.0 |
| pyo3-macros | 0.30.1 | MIT OR Apache-2.0 |
| pyo3-macros-backend | 0.30.1 | MIT OR Apache-2.0 |
| quote | 1.0.47 | MIT OR Apache-2.0 |
| r-efi | 5.3.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later |
| r-efi | 7.2.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later |
| rustc_version | 0.4.1 | MIT OR Apache-2.0 |
| rustix | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| rustversion | 1.0.23 | MIT OR Apache-2.0 |
| ruzstd | 0.9.1 | MIT |
| ryu | 1.0.23 | Apache-2.0 OR BSL-1.0 |
| semver | 1.0.28 | MIT OR Apache-2.0 |
| seq-macro | 0.3.6 | MIT OR Apache-2.0 |
| serde | 1.0.230 | MIT OR Apache-2.0 |
| serde_core | 1.0.230 | MIT OR Apache-2.0 |
| serde_derive | 1.0.230 | MIT OR Apache-2.0 |
| serde_json | 1.0.157 | MIT OR Apache-2.0 |
| serde_path_to_error | 0.1.20 | MIT OR Apache-2.0 |
| serde_urlencoded | 0.7.1 | MIT/Apache-2.0 |
| sha2 | 0.10.9 | MIT OR Apache-2.0 |
| sha2 | 0.11.3 | MIT OR Apache-2.0 |
| shlex | 2.0.1 | MIT OR Apache-2.0 |
| signal-hook-registry | 1.4.9 | MIT OR Apache-2.0 |
| signature | 3.0.0 | Apache-2.0 OR MIT |
| slab | 0.4.12 | MIT |
| smallvec | 1.16.6 | MIT OR Apache-2.0 |
| socket2 | 0.6.5 | MIT OR Apache-2.0 |
| subtle | 2.6.1 | BSD-3-Clause |
| syn | 2.0.119 | MIT OR Apache-2.0 |
| syn | 3.0.10 | MIT OR Apache-2.0 |
| sync_wrapper | 1.0.3 | Apache-2.0 |
| target-lexicon | 0.13.6 | Apache-2.0 WITH LLVM-exception |
| tiny-keccak | 2.0.2 | CC0-1.0 |
| tinyvec | 1.13.3 | Zlib OR Apache-2.0 OR MIT |
| tokio | 1.54.1 | MIT |
| tokio-macros | 2.7.2 | MIT |
| tower | 0.5.3 | MIT |
| tower-layer | 0.3.3 | MIT |
| tower-service | 0.3.3 | MIT |
| twox-hash | 2.1.5 | MIT |
| typenum | 1.20.1 | MIT OR Apache-2.0 |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| unicode-normalization | 0.1.26 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| version_check | 0.9.5 | MIT/Apache-2.0 |
| wasi | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| wasip2 | 1.0.4+wasi-0.2.12 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| wasm-bindgen | 0.2.130 | MIT OR Apache-2.0 |
| wasm-bindgen-macro | 0.2.130 | MIT OR Apache-2.0 |
| wasm-bindgen-macro-support | 0.2.130 | MIT OR Apache-2.0 |
| wasm-bindgen-shared | 0.2.130 | MIT OR Apache-2.0 |
| windows-core | 0.62.2 | MIT OR Apache-2.0 |
| windows-implement | 0.60.2 | MIT OR Apache-2.0 |
| windows-interface | 0.59.3 | MIT OR Apache-2.0 |
| windows-link | 0.101.0 | MIT OR Apache-2.0 |
| windows-link | 0.2.1 | MIT OR Apache-2.0 |
| windows-result | 0.4.1 | MIT OR Apache-2.0 |
| windows-strings | 0.5.1 | MIT OR Apache-2.0 |
| windows-sys | 0.101.0 | MIT OR Apache-2.0 |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 |
| wit-bindgen | 0.57.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| zerocopy | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
| zerocopy-derive | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
| zeroize | 1.9.2 | Apache-2.0 OR MIT |
| zmij | 1.0.23 | MIT |
| zstd | 0.13.6 | BSD-3-Clause |
| zstd | 0.14.5 | BSD-3-Clause |
| zstd-safe | 7.4.2 | BSD-3-Clause |
| zstd-safe | 8.4.0 | BSD-3-Clause |
| zstd-sys | 2.2.0+zstd.1.6.0 | BSD-3-Clause AND BSD-2-Clause |
