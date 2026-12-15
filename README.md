# GP-V — Graphe Positions-Variantes

GP-V est un moteur de base de données pour les parties d'échecs. Il garde chaque partie telle qu'elle a été acquise et la rejoue exactement. Il l'indexe par position, par suite de coups, par joueur, par date et par Elo. On l'interroge avec **VQL**, un langage fait pour les échecs.

Ce qui le distingue : **une réponse dit ce qu'elle sait**. Un compte est accompagné d'un certificat. Celui-ci indique combien de parties ont été décidées, combien restent inconnues (une date partielle, un nom absent…), et si un zéro est un zéro certain.

```text
count games where position = fen "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3"
count games where contains moves "Nf3 Nc6 Bb5 a6"
games where player = "Carlsen, Magnus" and date possible in 2016.03 limit 20
count games where elo.white >= 1800 and result = "1-0"
moves where position = fen "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1" continue 3 limit 20
```

**État : version 0.1, en développement.** Pour l'essayer en 15 minutes avec une base prête à interroger : [`docs/BETA.md`](docs/BETA.md).

- L'ABI C et le format de fichier peuvent encore changer.
- Rien n'est publié sur un registre (Docker, PyPI, npm, crates.io).
- Tout se construit depuis ce dépôt.
- Linux x86-64 est qualifié. Windows x64 est construit mais pas encore exécuté.

## Quatre façons de l'utiliser

| Usage | Ce qu'on obtient | Démarrage |
|---|---|---|
| **Serveur** (Docker) | un service HTTP/JSON par base, des jetons par portée, la sauvegarde en ligne | [`docs/EXPLOITATION.md`](docs/EXPLOITATION.md) |
| **Bibliothèque embarquée** (C) | `libgpv.so` / `libgpv.a` / `gpv.dll` et l'en-tête `gpv.h` : la base est un répertoire, ouvert dans le processus | [§ Bibliothèque C](#bibliothèque-c) |
| **Python** | `import gpv` : la même API en local (module natif) ou à distance (client HTTP) | [§ Python](#python) |
| **Ligne de commande** | `gpv` : créer, importer, interroger, vérifier, sauvegarder, exporter | [§ Ligne de commande](#ligne-de-commande) |

Il existe aussi un client TypeScript pour le serveur, dans `clients/ts`. Les mesures de taille et de vitesse, face à DuckDB et SQLite, sont dans [`docs/PERFORMANCE.md`](docs/PERFORMANCE.md).

## Construire

Il faut Rust 1.89 ou plus récent (vérifié avec 1.89). Avec `rustup`, `rust-toolchain.toml` choisit la version des images ; `cargo +1.89 …` la remplace. Depuis la racine du dépôt :

```bash
cargo build --release -p gpv-cli        # target/release/gpv
cargo build --release -p gpv-ffi        # target/release/libgpv.{so,a} ; en-tête crates/gpv-ffi/include/gpv.h
cargo build --release -p gpv-server     # target/release/gpv-server
docker build -f server/Dockerfile -t gp-v-server:0.1.0 .   # image du serveur
```

Pour le module Python, installez [maturin](https://www.maturin.rs) :

```bash
maturin build --release -m crates/gpv-py/Cargo.toml -o target/wheels
pip install target/wheels/gpv-*.whl
```

Cette wheel ne s'installe que sur une glibc au moins égale à celle de la machine de construction. Pour une wheel portable (`manylinux_2_28` : RHEL 8, Debian 10, Ubuntu 20.04 et suivantes), ajoutez `--zig --compatibility manylinux_2_28`, avec [Zig](https://ziglang.org) installé (`pip install ziglang`). C'est ce que fait la recette `tests/python/run.sh`.

## Ligne de commande

```bash
gpv base create ma-base
gpv base import ma-base parties.pgn autres.pgn.zst     # PGN brut ou compressé zstd ; bases SCID .si4/.si5 aussi
gpv query ma-base 'count games where contains moves "e4 c5 Nf3 d6"'
gpv base game ma-base 42                               # la partie telle qu'acquise
gpv base export-parquet ma-base export/                # games.parquet et moves.parquet
gpv base verify ma-base
gpv base backup ma-base sauvegarde/ && gpv base verify-backup sauvegarde/
```

`gpv base` sans argument liste toutes les commandes.

Une base volumineuse s'interroge plus vite après une optimisation. Ces étapes sont facultatives ; elles ne changent aucune réponse, seulement la vitesse :

```bash
gpv base aggregate ma-base
gpv base compact ma-base
gpv base collect ma-base --keep 1 --confirm
gpv base seek ma-base
```

## Python

```python
import gpv

gpv.create("ma-base")
with gpv.open("ma-base", write=True) as db:
    db.import_file("parties.pgn")

with gpv.open("ma-base") as db:
    page = db.query('count games where position = fen "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1"')
    print(page["count"], page["certificate"]["verdict"])
    for row in db.rows("games where elo.white >= 2700"):    # suit les pages
        print(row["white"], row["black"], row["result"])
    table = db.to_arrow("games where result = \"1-0\"", table="moves")   # pyarrow
```

`gpv.connect("http://serveur:8787", token=...)` rend un client HTTP doté des mêmes méthodes. `db.language()` décrit VQL et `db.content()` ce que contient la base : un programme peut écrire ses requêtes sans autre documentation.

## Bibliothèque C

```c
#include "gpv.h"

gpv_base *db;
char *json;
if (gpv_open("ma-base", GPV_OPEN_READ, &db) != GPV_OK) { fprintf(stderr, "%s\n", gpv_last_error()); return 1; }
if (gpv_query(db, "count games where contains moves \"Nf3 Nc6 Bb5 a6\"", NULL, NULL, &json) == GPV_OK) {
    puts(json);                 /* la page en JSON, certificat compris */
    gpv_free_string(json);
}
gpv_close(db);
```

Ajoutez `#include <stdio.h>` pour `fprintf` et `puts`. Pour la compilation, deux choix :
- **Bibliothèque partagée** : `cc app.c -Icrates/gpv-ffi/include -Ltarget/release -lgpv -Wl,-rpath,'$ORIGIN'`, puis placez `libgpv.so` à côté du programme. Sans `rpath`, définissez `LD_LIBRARY_PATH`.
- **Statique** : `cc app.c -Icrates/gpv-ffi/include target/release/libgpv.a -lpthread -ldl -lm -lrt -lutil`. Nommez le fichier `.a` : avec `-lgpv`, l'éditeur de liens préfère `libgpv.so` s'il le trouve.

Le contrat de l'ABI (codes d'erreur, mémoire, threads, annulation) est dans [`docs/ABI-C.md`](docs/ABI-C.md).

Une base est un répertoire. Elle accepte plusieurs lecteurs et un seul écrivain, et un verrou refuse le second écrivain. Une lecture voit toujours une génération complète.

## Ce qu'il faut savoir des réponses

- **Exactes ou inconnues, jamais approchées.** Une position est identifiée par son écriture complète, et jamais par un hachage. Un prédicat qui ne peut pas être décidé, comme une date partielle face à un intervalle, rend *inconnu* : la partie n'est comptée ni dedans ni dehors.
- **Le certificat.** Chaque compte dit combien de parties restent inconnues et si le zéro est certain. Par défaut, un échantillon de réponses est rejoué contre les parties enregistrées (`verify sample`). Il existe aussi `verify none` (plus rapide) et `verify full` (tout rejouer).
- **Les exports n'ont pas de certificat.** Un fichier Parquet ou Arrow le rappelle dans ses métadonnées : ce qui est calculé hors de GP-V n'est plus garanti par GP-V.

Le langage est décrit dans [`docs/VQL.md`](docs/VQL.md) , et le format de fichier dans [`docs/FORMAT.md`](docs/FORMAT.md). Pour un programme, `gpv language` décrit le langage et `gpv base content DIR` ce que contient une base.

## Performances

Les mesures portent sur un million de parties Lichess (B-1M) et sont comparées à DuckDB et SQLite. Elles sont publiées telles quelles, y compris quand GP-V est plus lent.

Voir [`docs/BANCS-RESULTATS.md`](docs/BANCS-RESULTATS.md) et le protocole [`docs/BANCS-PROTOCOLE.md`](docs/BANCS-PROTOCOLE.md).

## Documentation

| Document | Contenu |
|---|---|
| [`docs/EXPLOITATION.md`](docs/EXPLOITATION.md) | déployer et exploiter le serveur Docker |
| [`docs/HTTP.md`](docs/HTTP.md), `crates/gpv-server/openapi.json` | contrat HTTP |
| [`docs/ABI-C.md`](docs/ABI-C.md) | bibliothèque C et module Python natif |
| [`docs/VQL.md`](docs/VQL.md) | langage de requête |
| [`docs/FORMAT.md`](docs/FORMAT.md) | format d'une base |

## Licence

Double licence, au choix : MIT ([`LICENSE-MIT`](LICENSE-MIT)) ou Apache 2.0 ([`LICENSE-APACHE`](LICENSE-APACHE)).
