# GP-V — service HTTP, OpenAPI et clients (S3.9)

5 décembre 2026, tranche S3.9. Exigences : AAPI03–AAPI07, SDK01–SDK10, SDK13, SDK14, DK01–DK06, FIN15–FIN18. Version du contrat : **API 1.2.0**, indépendante de la version du logiciel (AAPI07).

## 1. Ce qui est livré

| Composant | Où | État |
|---|---|---|
| Serveur `gpv-server` (Rust, axum) | `crates/gpv-server` | recetté dans le conteneur de développement |
| Contrat machine OpenAPI 3.1 | `crates/gpv-server/openapi.json`, servi sur `/v1/openapi.json` | une seule source, embarquée dans le binaire |
| Image Docker | `server/Dockerfile`, `.dockerignore` | multi-étapes, épinglée par empreinte |
| Exemple de service Compose | `deploy/compose.yaml` | en service depuis le 5 décembre 2026 sous une configuration proche |
| Client Python | paquet `gpv` : `gpv.connect(url, token=...)` (`gpv/http.py`) | même API que `gpv.open` ; parité recettée |
| Client TypeScript/JavaScript | `clients/ts` (paquet `gpv-client`, ESM et déclarations) | recetté sur Node 24 ; navigateur pas encore |
| Exemples directs | `clients/examples` : `curl.sh`, `query.c` (libcurl), `query.ps1` | cURL et C exécutés ; PowerShell écrit, pas exécuté |

Le serveur appelle la même couche `host` que l'ABI C et le binding Python (`docs/ABI-C.md`) : mêmes codes, même JSON, même registre d'écrivains.

## 2. Routes (`/v1`)

| Route | Portée | Rôle |
|---|---|---|
| `GET /` | aucune | porte d'entrée (§2 bis) : opérations, portée de chacune, par où commencer |
| `GET /v1/health` | aucune | le processus vit ; ne lit pas la base |
| `GET /v1/ready` | aucune | la base est ouverte et lisible ; 503 pendant l'arrêt |
| `GET /v1/version` | aucune | versions (API, bibliothèque, ABI, format), capacités, `int64_fields`, limites, portées configurées |
| `GET /v1/openapi.json` | aucune | le contrat |
| `GET /v1/language` | aucune | VQL décrit par le moteur : règles, conditions, exemples, grammaire, structures nommées |
| `GET /v1/content` | read | ce que contient la base : parties, dates, résultats, Elo, et combien de parties donnent chaque donnée |
| `GET /v1/stats` | read | statistiques de la base |
| `POST /v1/query` | read | `{"query": VQL}` ou `{"ir": GP-V-IR}`, avec `after`, `budget`, `partial`, `certify`, `verify` (`none`, `sample` par défaut, `full` : K22), `seed`, `unknown`, `reference` : une page, certificat compris (`docs/VQL.md` §3.6) |
| `GET /v1/versions/{id}/pgn` | read | octets de la version tels qu'acquis (`application/x-chess-pgn`) |
| `POST /v1/export` | read | `{"query", "table": "games"\|"moves", "format": "parquet"\|"arrow"}` : parties ou coups d'une requête `games`, en Parquet (Zstandard) ou en flux Arrow IPC (K29) ; construit en mémoire, un seul export à la fois (sinon 503 `overloaded`), arrêté au délai des requêtes (504) et dès qu'il dépasse `GPV_MAX_EXPORT_BYTES`, 256 Mio par défaut (422 `too_large`, rien n'est renvoyé) ; les métadonnées du fichier portent la base, la génération, la requête et l'avertissement qu'un calcul fait hors de GP-V n'a pas de certificat |
| `POST /v1/import?origin=&partial=&keep_prefix=` | import | corps PGN brut ou zstd, puis publication ; reconstruit les totaux agrégés s'ils manquent ou ont plus de 1 % de retard (`aggregate` dans la réponse, `aggregate_error` en cas d'échec) |
| `POST /v1/curate` | admin | `{"expected", "op", "author", "reason"}` : une opération du journal |
| `POST /v1/admin/verify` | admin | vérification complète |
| `POST /v1/admin/backup` | admin | `{"name"}` : sauvegarde dans le répertoire de sauvegardes du serveur |
| `POST /v1/admin/aggregate` | admin | construit les totaux agrégés des comptages (S4), sans attendre un import ; les lectures attendent |
| `POST /v1/admin/reindex` | admin | construit les index qui manquent à la base (par exemple les demi-coups de S4) ; les lectures attendent |
| `POST /v1/admin/compact` | admin | compaction complète en un segment ; les lectures attendent pendant qu'elle tourne |
| `POST /v1/admin/collect` | admin | `{"keep": N, "confirm": bool}` : fichiers qu'aucune des `keep` dernières générations ne référence (défaut 2, au moins 1), ventilés par répertoire ; supprimés seulement avec `"confirm": true` |

- **Pas de page de toutes les lignes en une réponse** (`all`) : un client suit `next` page par page (SDK08). L'export `POST /v1/export` (K29) est le seul envoi en bloc. Il est borné par le délai des requêtes et par sa taille en mémoire ; un gros export passe par la ligne de commande (`gpv base export-parquet`) ou par Python (`to_arrow`, `export_parquet`).
- **Pas de paquets ni de deltas par HTTP** : ils restent à la CLI et aux bibliothèques. Les clients HTTP lèvent `UnsupportedError`.
- **Aucun chemin du serveur n'est lu depuis une requête** : l'import reçoit des octets, et une sauvegarde reçoit un nom (au plus 64 caractères parmi `[A-Za-z0-9._-]`, sans point initial). Une sauvegarde existante n'est jamais écrasée.

## 2 bis. Auto-découverte (API 1.1.0)

Décision de l'utilisateur du 14 décembre 2026 : un programme, ou un agent, qui ne connaît que l'adresse du serveur doit trouver seul comment s'en servir. Trois lectures suffisent :

1. `GET /` liste les opérations, avec la portée que chacune demande, et dit par où commencer. La liste est tirée de `openapi.json` : elle ne peut pas s'en écarter.
2. `GET /v1/language` décrit VQL : les règles à connaître, chaque condition avec un exemple, des questions en clair avec leur requête, la grammaire complète. Les tests vérifient que chaque exemple s'exécute (sauf ceux qui citent un numéro de joueur ou de source absent de la base), que chaque condition du moteur est décrite et que chaque mot lu par l'analyseur est dans la grammaire.
3. `GET /v1/content` dit ce que la base permet de demander. Exemple : `{"field": "round", "games": "0"}` signifie qu'aucune partie ne donne sa ronde ; une condition sur `round` y serait toujours « inconnue ».

- `/` et `/v1/language` n'ont pas besoin de jeton : ils ne disent rien de la base. `/v1/content` demande la portée `read`.
- `content` est exact, pour les parties que voient les requêtes. Il est calculé à la première demande après chaque publication (1,2 s pour 1,26 million de parties), puis gardé en mémoire. Les étiquettes non indexées n'y figurent pas.
- Une base d'avant l'index des fiches répond 400 et dit de la réindexer.
- **Mêmes informations ailleurs** : `db.content()` et `db.language()` en Python (local et HTTP) et en TypeScript ; `gpv language` et `gpv base content DIR` en ligne de commande. Dans la bibliothèque C : `gpv_content` et `gpv_language` (ABI 0.2).

## 2 ter. Explorateur et interface des joueurs (API 1.2.0)

- **`POST /v1/explore`** (portée `read`) : l'explorateur d'une position (`docs/EXPLORER.md`). Corps : `{"fen": "…"}`, quatre champs FEN suffisent ; facultatifs : `move` (parties de référence de ce seul coup, en SAN), `limit` (20 par défaut, 500 au plus) et `offset`. Pour chaque coup joué depuis la position : parties, résultats, Elo moyens, dates, score, performance, et **`fen_after`**, la position après le coup, à explorer à son tour.
- **`GET /ui`** : une page pour les joueurs, sans jeton ni donnée propre. Elle affiche un échiquier, les coups joués depuis la position avec leurs résultats, et les parties de référence ; un clic sur un coup avance. Ses trois fichiers sont intégrés au binaire, et une politique de sécurité du contenu stricte (`default-src 'none'`) lui interdit tout chargement venu d'ailleurs. Sur un serveur ordinaire, elle demande un jeton de lecture, qu'elle garde dans l'onglet seulement.
- **Mode local** : `gpv-server --local BASE [--port N]` (8787 par défaut) ouvre la base en lecture seule et n'écoute que sur `127.0.0.1`. Seules les lectures y sont permises, **sans jeton** : aucun jeton n'est lu, donc import, curation et administration répondent 401. Les en-têtes `Host` et `Origin` restent contrôlés (`127.0.0.1` et `localhost`, sur ce port). C'est la manière de donner l'interface à un joueur sur son propre ordinateur : `http://127.0.0.1:8787/ui`.

## 2 quater. Testeurs : jetons personnels et serveur en lecture seule

- **Jetons personnels.** En plus de `api_SCOPE_token`, le serveur lit dans `GPV_TOKEN_DIR` les fichiers `api_SCOPE_token_NOM` (NOM : 1 à 32 caractères parmi a-z, 0-9 et `-`). Chacun ouvre sa portée. Le journal nomme qui a fait la requête (`POST /v1/query 200 12 ms read:testeur1`), jamais le jeton. Un jeton identique à un autre est écarté au démarrage, et seul le premier lu, de portée la plus basse, est gardé. Pour retirer l'accès d'un testeur, on retire son fichier et on redémarre : les autres jetons restent valables.
- **Lecteur qui suit l'écrivain.** Un serveur en lecture seule (`GPV_WRITE=0`) regarde toutes les 5 secondes si la base a publié une autre génération. Si c'est le cas, il la rouvre (ligne `base generation N, followed`). Une requête en cours finit sur la génération où elle a commencé.
- **Accès extérieur en lecture.** Un second serveur sur la même base, en lecture seule (`GPV_WRITE=0`, volume monté en lecture seule), avec ses propres jetons de lecture et des limites plus serrées (`GPV_QUERY_TIMEOUT_S`, `GPV_MAX_INFLIGHT`, `GPV_MAX_EXPORT_BYTES`), peut être publié derrière un proxy inverse TLS sans exposer l'écrivain. Son nom public s'ajoute à `GPV_ALLOWED_HOSTS` et à `GPV_ALLOWED_ORIGINS` (pour la page `/ui`).
- **Ajouter un testeur** : déposer le fichier `api_read_token_NOM` dans `GPV_TOKEN_DIR` (un secret Docker, par exemple), puis redémarrer le serveur. Transmettre le jeton par un canal privé.

## 3. Règles du contrat

- **Entiers 64 bits (A04, SDK07).** Tout entier rangé sous une clé de `int64_fields` (identifiants, générations, compteurs, graine…) circule en **chaîne décimale**. Seuls `ply`, `checked`, `confirmed`, `lowest` et `highest`, petits et bornés, restent des nombres JSON. Un test (`unlisted_int_keys`, et la recette HTTP) échoue si un autre entier apparaît. Les clients reconvertissent sans perte : `int` en Python, `bigint` en TypeScript. La graine 2^64 − 1 fait l'aller-retour exacte.
- **Erreurs.** Le corps est toujours `{"error": {"code", "message", "engine_status"?}}`, même pour les erreurs qu'axum produit avant le traitement : corps trop grand, mauvaise méthode, paramètres d'URL invalides (revue du 10 décembre 2026, API-2/3).

  | HTTP | Codes |
  |---|---|
  | 400 | `invalid`, `syntax`, `cursor` |
  | 401 | `unauthorized` (avec `WWW-Authenticate: Bearer`) |
  | 403 | `forbidden` (portée, hôte, origine), `read_only` |
  | 404 | `not_found` |
  | 405 | `method_not_allowed` (avec `Allow`) |
  | 409 | `locked`, `stale`, `conflict` |
  | 413 | `too_large` : corps trop grand |
  | 422 | `budget` ; `too_large` : export au-delà de `GPV_MAX_EXPORT_BYTES` |
  | 503 | `overloaded`, `shutting_down` (avec `Retry-After`) |
  | 504 | `timeout` |
  | 507 | `disk_full` |
  | 500 | `integrity`, `corrupt`, `format_version`, `overflow`, `io`, `internal` |

- **Pagination.** Curseur opaque `next`, lié à la requête et à la génération ; `null` à la fin. Un curseur d'une autre génération rend `cursor` : le client ne mélange jamais deux générations.
- **Réponses décrites.** Chaque réponse JSON a son schéma dans `openapi.json`, et chaque statut qu'une route peut rendre y est déclaré. La recette enregistre toutes les réponses qu'elle reçoit et les valide contre ce contrat (`tests/http/openapi_validate.py`). Un client doit ignorer les champs qu'il ne connaît pas : en ajouter n'est pas un changement incompatible.
- **Capacités.** `GET /v1/version` liste les opérations offertes dans `capabilities` : `query`, `certificate`, `cancel`, `game`, `stats`, `export`, `import`, `curate`, `verify`, `backup`, `compact`, `collect`, `reindex`, `aggregate`. Ses `limits` donnent `query_bytes`, `import_bytes`, `export_bytes` et `query_timeout_s`.

- **Causes internes.** Une erreur 500 ou 507 ne rend que son code ; la cause, qui peut citer un chemin du serveur, va dans le journal.
- **Sans jeton**, `GET /v1/version` donne les portées configurées et les limites, jamais les jetons : un client en a besoin pour se connecter. C'est voulu.

### 3 bis. Versions et dépréciation (AAPI07, SDK08)

Revue du 10 décembre 2026, API-4. La version du contrat (`api`, ici 1.1.0) suit le versionnage sémantique, indépendamment de celle du logiciel.

- **Changements compatibles** (version mineure ou correctif, `1.x`) :
  - ajouter une route, un champ de réponse, un paramètre facultatif, une capacité ou un code d'erreur dans un statut déjà déclaré ;
  - corriger un comportement contraire à ce document.

  Un client 1.x doit donc ignorer les champs inconnus, et traiter un code d'erreur inconnu selon son statut HTTP.
- **Changements incompatibles** : retirer ou renommer une route, un champ ou un code ; changer un type ou le sens d'une valeur ; rendre obligatoire un paramètre. Ils n'ont lieu que dans un nouveau préfixe (`/v2`), servi à côté de `/v1`.
- **Dépréciation.** Un élément déprécié est marqué `deprecated` dans `openapi.json`, signalé dans `CHANGELOG.md`, et ses réponses portent l'en-tête `Deprecation` (RFC 9745), avec `Sunset` (RFC 8594) quand la date de retrait est fixée. Il reste servi **au moins 6 mois**, et au moins jusqu'à la version mineure suivante du logiciel. `/v1` reste servi au moins 12 mois après l'arrivée de `/v2`.
- **Clients.** Les clients Python et TypeScript refusent un serveur dont l'`api` n'est pas en 1.x (`incompatible`).

## 4. Sécurité (AAPI04, AAPI05, FIN15)

Tout est fermé par défaut.
- **Jetons par portée** : `read` < `import` < `admin`. Ils sont lus dans `/run/secrets/api_{read,import,admin}_token` (secrets Docker) et comparés en temps constant. Un jeton de moins de 32 caractères est ignoré. Sans jeton configuré, toutes les routes de données répondent 401.
- **Hôte** : l'en-tête `Host` doit figurer dans `GPV_ALLOWED_HOSTS` (défaut : `gpv`, `localhost` et `127.0.0.1` ; un déploiement ajoute ses propres noms), contre le rebinding DNS.
- **Origine** : une requête qui porte une `Origin` absente de `GPV_ALLOWED_ORIGINS` (vide par défaut) est refusée, quelle que soit sa méthode, requêtes « simples » comprises. Une origine permise reçoit un CORS exact.
- **Bornes** :
  - le jeton est contrôlé avant la lecture du corps : un client sans jeton valide ne fait jamais charger un corps au serveur ;
  - 256 connexions ouvertes au plus (`GPV_MAX_CONNECTIONS`), en-têtes reçus en 10 s au plus, connexion inactive fermée au bout du même délai (`GPV_HEADER_TIMEOUT_S`) ;
  - corps de requête 64 Kio, import 64 Mio, deux imports reçus à la fois au plus (au-delà 503 `overloaded`) ;
  - 4 appels au moteur à la fois, 32 en file, au-delà 503 ;
  - un export à la fois, 256 Mio en mémoire au plus (`GPV_MAX_EXPORT_BYTES`), au-delà 422 `too_large` ;
  - un import HTTP publie par lots de 256 Mio (`GPV_IMPORT_BATCH_MIB`) : sa mémoire reste sous la limite du conteneur ;
  - requête coupée à 120 s : le drapeau d'annulation du moteur est levé, et la requête l'est aussi si le client se déconnecte.
- **Transport.** Le serveur parle HTTP, sans TLS : un proxy inverse ou un réseau privé chiffré doit assurer la protection du transport (`docs/EXPLOITATION.md`).
- **Journaux** : une ligne par requête (méthode, route, statut, durée), sans texte de requête, corps, jeton ni nom. La recette vérifie l'absence des jetons et des noms.

## 5. Docker (DK01–DK06, FIN16)

- **Image.**
  - Construction : `rust:1.100.0-trixie` épinglée par empreinte, `cargo build --locked`.
  - Exécution : `debian:trixie-slim@sha256:8aa5a7bf…`, sans chaîne d'outils, utilisateur `gpv` (uid 10001).
  - Système de fichiers en lecture seule ; `/tmp` en tmpfs de 16 Mio.
- **Volumes.** un pour la base (`/base`), un pour les sauvegardes (`/backups`). Jamais de `down -v`.
- **Arrêt.** Processus au premier plan. Sur SIGTERM, il refuse toute nouvelle écriture (503 `shutting_down`), finit les requêtes en cours et sort au bout de `GPV_SHUTDOWN_TIMEOUT_S` (20 s, sous les 30 s de `stop_grace_period`).
- **Santé.** `gpv-server --probe` interroge `GET /v1/ready` en 3 s au plus et ne modifie rien.
- **Ressources.** 2 CPU, 2 Gio, 256 processus.
- **CLI d'administration** (DK06). `gpv base …` s'exécute sur une base que le serveur ne tient pas ; sinon le verrou d'écriture la refuse (T01).

Les procédures (démarrage, sauvegarde, restauration, mise à jour, compaction) sont dans `docs/EXPLOITATION.md`. Mesures sur PGN Mentor, les 5 et 6 décembre 2026 : sauvegarde en ligne de 9,6 Go en 10 min 18 s ; vérification de la sauvegarde en 33 s ; restauration de 10,2 Go en 10 min 54 s ; compaction de 183 segments en un, 12 min 45 s.

## 6. Essai en service réel

### Base du service : PGN Mentor (5 et 6 décembre 2026)

- **Import par l'API.** Les 1 465 fichiers (3,24 Go) ont été envoyés un par un à `/v1/import` par `tools/import_http.py`, avec le jeton d'import désigné par `--token-file`. L'outil est reprenable.
- **Décision Q3 appliquée** (4 décembre 2026, garder le préfixe légal). Les 37 fichiers contenant un coup illégal ont été renvoyés en `partial` + `keep_prefix`. Les parties déjà publiées ont été sautées ; les 45 parties fautives sont publiées comme partielles.
- **Résultat, identique à la base construite par la CLI** : 4 806 573 observations et versions, 4 133 317 trajectoires, 345 525 014 occurrences de positions, 1 465 sources. Aucun rejet, aucune partie non publiée.
- **Défaut trouvé et corrigé.** La fusion des segments de tête ne suivait que la curation. À 1 012 segments, le service a atteint sa limite de fichiers ouverts (EMFILE), sans perte. Désormais :
  - chaque import fusionne les segments de tête ;
  - la limite de fichiers ouverts du service passe à 65 536 ;
  - un test de non-régression couvre le cas.
- **Mesures.**
  - Import : de 0,2 à 1 Mo/s par l'API (environ 5 h 10 pour le passage principal). Le renvoi des 37 fichiers a pris 2 h 50, car le moteur relit les observations existantes.
  - Une requête sélective répond en 0,3 s.
  - **Comptages sur toute la base (S4, 6 décembre 2026)**, service de 2 Gio, base compactée (un segment) :

    | Requête | Avant S4 | Index des demi-coups | Fiches pré-calculées | Totaux agrégés |
    |---|---|---|---|---|
    | `count games` | > 120 s (183 segments), 20 s (1 segment) | 1,2 s | 1,6 s | < 0,05 s |
    | `count games where result = "1-0"` | 84 s | 13,7 s | 1,8 s | < 0,05 s |
    | `… date certain in 2000..2010` | — | 4,1 s | 1,7 s | < 0,05 s |
    | `… elo.white >= 2700 and elo.black >= 2700` | — | — | — | < 0,05 s |
    | `… plies > 0` | — | 70,2 s puis 35,0 s | 2,3 s | < 0,05 s |
    | `… plies > 60 and result = "1-0"` | — | 27,0 s | 1,8 s | < 0,05 s |
    | `… not (result = "1/2-1/2" or elo.black < 2000)` | — | — | 2,0 s | < 0,05 s |
    | `… plies > 60 and elo.white >= 2700` (aucun regroupement) | — | — | 1,8 s | 1,8 s (fiches) |

    - **Totaux agrégés (FORMAT §5.7).** Construits par `POST /v1/admin/aggregate` en 9 s : 52 820 cases, 2,6 Mo. La vérification complète n'a trouvé aucune anomalie. Sur 11 requêtes, dont des bornes qui coupent une tranche d'Elo, le nombre, les parties et les versions inconnues sont identiques à ceux de l'interpréteur de référence.
    - **Sans index.** `plies` lisait la trajectoire. Dans l'ordre des versions, les parties dédupliquées renvoient à des trajectoires plus anciennes : 452 731 blocs décompressés au lieu de 42 899 dans l'ordre des trajectoires. Évaluer les comptages dans l'ordre des trajectoires a été essayé puis retiré : c'était plus lent (relecture des versions), et la certification suppose l'ordre des identifiants.
    - **Index et fiches.** Depuis le 6 décembre 2026, le nombre de demi-coups est indexé (`ix_plies`), et chaque version a une fiche de comptage pré-calculée (`ix_fact`, FORMAT §5.7). Un comptage sur le résultat, la date, les Elo et les demi-coups lit ces fiches au lieu des versions.
    - **Mise à jour de la base du service.** Elle a été réindexée par `POST /v1/admin/reindex` (103 s), compactée (463 s), nettoyée (22 fichiers, 7,0 Go), puis vérifiée sans anomalie.
    - **Exactitude.** Sur 9 requêtes, le nombre, les parties et les versions inconnues sont identiques à ceux de l'interpréteur de référence.
    - **Autres critères.** Un filtre sur d'autres critères (noms, étiquettes, coups) lit toujours les versions. `GET /v1/stats` donne les totaux instantanément.
- **Autotest borné** (`--selftest`) : des requêtes `limit 1` et une curation invalide refusée en 400 vérifient les portées. Il reste rapide quelle que soit la taille de la base ; la vérification complète passe par `POST /v1/admin/verify` ou la CLI.

## 7. Recette

`tests/http/run.sh`, lancée dans l'image de développement, démarre trois serveurs sur des bases neuves, avec des jetons aléatoires, et un serveur en lecture seule sur PGN Mentor (délai de requête de 2 s). Il vérifie ensuite :

- **Contrat brut** (`tests/http/test_http.py`, urllib, 11 tests) :
  - routes publiques ; 401 et 403 selon la portée ; `Host` et `Origin` refusés ;
  - pages suivies jusqu'au bout ; entiers en chaînes et garde des clés ;
  - erreurs `syntax`, `cursor`, `invalid`, `too_large` (413), `method_not_allowed` (405) ; route inconnue ;
  - partie et 404 ; curation et `stale` ;
  - noms de sauvegarde hostiles ; sauvegarde jamais écrasée ;
  - serveur en lecture seule ; requête longue coupée en 504 sur PGN Mentor.
- **Réponses contre le contrat** : chaque réponse reçue par la recette, statut et corps, validée contre `openapi.json`.
- **Exemples directs** : `curl.sh`, et `query.c` compilé avec `-Werror` contre libcurl.
- **Parité Python** (`tests/http/test_client.py`, 7 tests, roue installée) :
  - `gpv.open` et `gpv.connect` donnent les mêmes pages (8 requêtes), les mêmes lignes à travers les pages, les mêmes parties et statistiques ;
  - les mêmes erreurs typées, et la même curation, `StaleError` compris ;
  - en plus, côté HTTP : erreurs propres au transport, jeton absent de `repr`, 64 bits exacts.
- **TypeScript** (`clients/ts/test`, `node --test`, 3 tests) : import, pages, `bigint`, partie, erreurs (dont `aborted` par `AbortSignal`, `transport` et `too_large` sur un export), curation. Dans Chromium, 19 contrôles, dont l'export Parquet et Arrow.
- **Arrêt et journaux** : SIGTERM donne le code 0 et les lignes « stopping » puis « stopped » ; aucun jeton ni nom dans les journaux.

## 8. Ce qui manque

- **CommonJS.** Il n'est pas fourni : l'ESM est la référence. Le client TypeScript est qualifié dans Chromium (§7).
- **Client HTTP Rust (SDK03).** Il n'est pas livré : RFC-02 a réduit les SDK de V0 à OpenAPI, Python et TS/JS. C'est à confirmer.
- **Génération des clients depuis OpenAPI** (SDK10, SHOULD). Les clients sont des enveloppes minces écrites à la main.
- **Pas d'idempotence serveur** : les écritures ne sont jamais rejouées par les clients.
- **Publication** sur PyPI et npm : elle attend une autorisation.
