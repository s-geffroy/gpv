# GP-V — Protocole préenregistré des bancs B01–B07 (porte G4)

7 décembre 2026. Ce protocole répond à FIN19 : il fixe **avant toute mesure** le matériel, les corpus, les requêtes, les métriques, les méthodes et les critères de décision. Il est versionné dans Git ; le commit qui l'introduit précède tout résultat, et chaque fichier de résultats cite ce commit. Une modification ultérieure est un nouveau commit, motivé dans §10, et les résultats déjà obtenus restent publiés.

Exigences couvertes : B01–B05, B07, F04, F05, FIN19–FIN21, A08, P04 et AT21 (choix du codec), AT23 (1 M). B06 (cibles K) est V1 : ses classes sont mesurées ici à titre d'information, sans valeur de qualification.

## 1. Matériel et système (B04, F05)

| Élément | Valeur |
|---|---|
| Machine | VPS virtualisé (QEMU), processeur AMD EPYC 9354P, 4 cœurs visibles |
| Mémoire | 15 Gio, plus 4 Gio d'échange (fichier) |
| Disque | disque virtuel (`QEMU HARDDISK`, non rotatif), ext4, 89 Go libres au départ |
| Système | Ubuntu 24.04.5, noyau 6.8.0 |
| Conteneur de mesure | conteneur de développement `gp-v-dev:8`, puis `gp-v-dev:9` qui ajoute pgn-extract (Debian trixie), limité à **3 cœurs et 10 Gio** par cgroup |
| Binaires | `gpv` (CLI) et module Python natif, compilés en `release` depuis le commit mesuré |

**Écarts à R04 (déclarés, non corrigés).** R04 décrit un PC dédié de 4 à 8 cœurs, 16 Go et NVMe, sans échange nécessaire. Ici :
- la machine est partagée avec d'autres applications : les mesures peuvent être perturbées par des voisins ;
- le disque est virtuel, ses performances réelles sont inconnues ;
- de l'échange est actif sur l'hôte ;
- le budget moteur est donc fixé par le cgroup du conteneur (10 Gio), et la proposition A08 de 8 Gio moteur est vérifiée par mesure du pic mémoire (§4).

Les résultats sont étiquetés **« VPS, indicatif »**. La qualification R04 complète du profil Desktop demande un PC dédié ; elle est rattachée à la même étape que Windows (G4, matériel à fournir).

## 2. Corpus (B01, F04, FIN21)

| Rôle | Corpus | Licence | Usage |
|---|---|---|---|
| **Qualification 1 M** (F04, AT23) | Lichess, parties standard classées, **janvier à juillet 2013** (7 fichiers `.pgn.zst`) | CC0 | mesures publiées, sans noms de joueurs (B01) |
| Échantillon de réglage | Lichess 2013-01 seul | CC0 | choix des paramètres de requêtes (§5) ; déjà utilisé en développement |
| Échantillon de test | Lichess 2013-02 à 2013-07 | CC0 | jamais regardé avant ce protocole ; les mesures portent sur le corpus complet |
| Référence de qualité OTB (profil Desktop) | PGN Mentor, 4 806 573 parties (base du service `gpv`) | droits réservés | mesures locales seulement, résultats publiés, jamais la base |
| Cas adversariaux et générés | fixtures et fuzzing du dépôt (`tests/`, `crates/gpv-core/tests/fuzz_parsers.rs`) | du dépôt | exactitude, déjà en recette |

Empreintes SHA-256 des sept fichiers : celles publiées par Lichess (`work/corpus/lichess/sha256sums.txt`), vérifiées au téléchargement le 7 décembre 2026 (`sha256sum -c`, 7 OK).

**À publier pour le corpus (B01)** : nombre de parties, distribution des longueurs (demi-coups), mois, cadences (`TimeControl`), positions initiales non standard (`FEN`), résultats, doublons exacts, erreurs et rejets.

**À publier pour F04** : observations, versions, trajectoires distinctes, coups, occurrences, positions distinctes, rejets, nombre de sources. Le nombre d'identités actives distinctes doit être **≥ 1 000 000** sans aucune copie. Rien n'est dit de l'unicité historique des rencontres.

**Exactitude (K11).** Chaque enregistrement des sept fichiers est rejoué par chess.js 1.4.0, implémentation indépendante, avec un décodage zstd indépendant (`tools/oracle/realcorpus.mjs`). Exigence : 0 écart de position, et chaque octet couvert.

## 3. Bases mesurées

- `B-1M` : base neuve, créée sous `/data/bench/`, puis importée des sept fichiers par la CLI (`gpv base import --partial`), un import par fichier, dans l'ordre des mois. Les totaux agrégés sont construits automatiquement à la fin de l'import.
- Variantes de codec (§7) : la même base, réécrite par compaction complète avec un codec imposé à toutes les tables.
- Le service `gpv` (PGN Mentor) n'est pas modifié. Ses mesures OTB passent par des requêtes en lecture.

## 4. Métriques (B02)

Pour chaque mesure, on enregistre : commit, binaire, paramètres, date et heure UTC, numéro de répétition, état du cache (§6), durée murale, temps CPU utilisateur et système, **pic de mémoire résidente** (RSS max), et la réponse (compte et nombre de lignes) pour contrôler l'exactitude.

| Famille | Mesures |
|---|---|
| Import | durée, parties/s, occurrences/s, pic RSS, espace temporaire, taille finale |
| Réimport | réimport du même fichier : durée, aucune version ajoutée (idempotence) |
| Ouverture | durée d'ouverture seule, séparée de la première requête |
| Requête | durée de la première page et du compte complet, séparées ; p50 et p95 |
| Disque | octets des segments, des sources, total du répertoire ; octets par partie |
| Maintenance | vérification, compaction, sauvegarde, restauration, réindexation, totaux |

Les journaux, sorties brutes et fichiers de résultats (JSON Lines) sont conservés dans `work/s4/bench/` et résumés dans `docs/BANCS-RESULTATS.md`. **Aucune requête lente n'est retirée** ; échecs et dépassements sont publiés.

## 5. Charges de travail (B03)

Les requêtes sont dans `tools/bench/queries.tsv`, en VQL. Les paramètres qui dépendent du corpus sont tirés **du seul échantillon de réglage**, par `tools/bench/derive.mjs`, selon ces règles fixées d'avance :
- joueur fréquent : le joueur qui a le plus de parties en 2013-01 ;
- joueur rare : le premier joueur, dans l'ordre du fichier, qui n'a qu'une partie en 2013-01 ;
- position rare : la position au 12ᵉ demi-coup du premier enregistrement dont cette position est unique en 2013-01 ;
- séquence rare : les demi-coups 7 à 12 de ce même enregistrement.

Les noms n'apparaissent pas dans les résultats publiés (B01). Le fichier de paramètres reste hors Git. Son empreinte SHA-256, calculée avant ce commit, est `d05a79b5b7094e1c67e57801c0cc7cf472d217f23e803eb730ebd69051ca7e8d`.

**Règle « absent ».** Une requête dite absente doit donner 0 sur le corpus complet. Sinon, elle est reclassée « rare » dans les résultats, sans être remplacée.

| Classe | Contenu | Requêtes |
|---|---|---|
| W01 import | les sept fichiers, base neuve | §3 |
| W02 documentaire | joueurs fréquent, rare et absent ; tournoi et mois ; compte d'un joueur | d1–d5 |
| W03 position | positions fréquente, rare et absente ; page | p1–p4 |
| W04 séquences | suites de coups fréquente, rare et absente ; début de ligne | s1–s4 |
| W05 multicritères | combinaisons d'Elo, de résultat, de ligne, de joueur, de date et de matériel | m1–m4 |
| W06 ouvertures | classement ECO, coups depuis une position, nom d'ouverture, continuations | o1–o4 |
| W07 statistiques | comptes globaux et filtrés (fiches et totaux) | t1–t4 |
| W08 reconstruction | relecture en PGN de 200 versions tirées au hasard (graine 42) | — |
| W09 maintenance | `verify`, compaction complète, sauvegarde, vérification de sauvegarde, restauration | — |
| W10 concurrence | 3 lecteurs (un par cœur) sur le mélange W02–W07, sans puis avec un import simultané | — |

**Exécution.** Les requêtes passent par le module Python natif, dans un processus de mesure qui ouvre la base une fois. L'ouverture est mesurée à part, dans un processus neuf, 10 fois.

**Répétitions.**
- Débit d'import : 5 imports complets sur bases neuves.
- Chaud : chaque requête est jouée une fois pour chauffer, puis 30 fois. Avec 4 ou 5 requêtes par classe, cela fait au moins 120 mesures par classe.
- Froid : 10 fois par requête, soit 40 à 50 mesures par classe. Il y en a moins de 100, car chaque mesure froide impose de vider le cache de la base (§6) et de rouvrir la base.
- W08 : 200 versions, 3 passes. W10 : 3 passes de 5 minutes par configuration.

## 6. Chaud et froid

- **Chaud** : la base est ouverte dans le processus, et la même requête vient d'être jouée.
- **Froid** : avant chaque mesure, toutes les pages des fichiers de la base sont retirées du cache du système (`posix_fadvise(POSIX_FADV_DONTNEED)`), et la base est rouverte. Le retrait est **vérifié** par `mincore` : la proportion de pages encore en mémoire est mesurée avant la requête et publiée. Si elle dépasse 1 %, la mesure est étiquetée « froid non vérifié », conformément à B03.

On ne peut pas vider le cache de tout le système sans être administrateur de l'hôte : seul le cache des fichiers de la base est visé.

## 7. Codecs (P04, B05, AT21)

Les trois codecs de bloc du format 0.2 sont comparés à exactitude égale :
- **C0** `Plain` (référence simple) ;
- **C1** `Delta` (clés compressées par préfixe commun) ;
- **C2** `DeltaZstd` (C1, puis Zstandard par bloc ; défaut actuel).

**Méthode.** `B-1M` est compactée trois fois, une fois par codec. Pour chaque variante, on mesure :
- la taille ;
- W02 à W08, à chaud et à froid ;
- l'égalité des réponses avec C2.

**Référence de stockage** : PGN d'origine compressé par zstd (`.pgn.zst` de Lichess) et PGN brut.

**Règle de choix (FIN20).**
1. Écarter tout codec incorrect ou hors budget mémoire.
2. Parmi les autres, garder celui qui minimise le disque total sans dégrader de plus de 10 % le p95 chaud d'aucune classe W02 à W07, par rapport au plus rapide.
3. À égalité, garder le plus simple.

## 8. Témoins (B05)

Ils sont mesurés sur le même corpus et avec les mêmes requêtes, quand leur langage permet de les exprimer. Chaque témoin tourne en processus séparé et n'est jamais lié à GP-V.

| Témoin | Mesures | Mise en œuvre |
|---|---|---|
| PGN + zstd | stockage | fichiers d'origine |
| Scid 4.7 (si4) | import, taille, recherches par en-têtes et par position, si son interface de script le permet | image `gp-v-scid:1` déjà utilisée en G1 |
| SQLite 3.54.1 (module `node:sqlite` de Node 24) | import, taille, requêtes documentaires, de position et de séquence | schéma de référence : une table des parties avec ses en-têtes, une table des positions (clé de position, partie, demi-coup), index B-tree. Les positions sont celles que calcule `gpv positions`. Le témoin mesure le **coût de stockage et de requête** d'un SGBD généraliste, pas son analyse PGN |
| pgn-extract | recherche par position et par en-têtes dans le PGN, par parcours | paquet Debian, dans une nouvelle étiquette de l'image de développement |
| CQLi 1.0.8 | requêtes de motifs (matériel, Q02) par parcours | binaire déjà utilisé en S3.7 |
| OCGDB, Aix/DuckDB | à tenter | publiés comme « non reproduits » avec la cause, si la construction ou l'exécution échoue dans le conteneur |
| Explorer de Lichess | non mesuré en V0 | l'explorer agrégé relève du profil Serveur (RFC-10, G6) |

Les témoins ne servent qu'à comparer. Aucune supériorité n'est revendiquée sans le critère du §9.

## 9. Critères de décision (FIN20, B07, A08)

**Profil d'usage Desktop**, fixé ici : une base personnelle ou de référence d'environ un million de parties. Les recherches documentaires, de position, de séquence, multicritères et d'ouvertures (W02 à W06) dominent ; l'import est occasionnel.

**Indicateurs principaux** :
1. le disque total pour le corpus de 1 M, sources comprises ou non (les deux sont publiés) ;
2. le p95 chaud de chaque classe W02 à W06.

**Avantage revendicable** : une amélioration d'au moins **20 %** sur un indicateur principal face à un témoin, à coût opposé comparable (dégradation d'au plus 10 % sur l'autre indicateur), à exactitude égale, répétitions et incertitudes publiées.

**Échec (B07)** : si GP-V n'améliore aucun compromis pertinent face aux témoins, la revendication d'avantage est suspendue et l'architecture réévaluée. Ce résultat est publié tel quel.

**Budget mémoire (A08)** : le pic RSS de chaque processus de mesure doit rester sous 8 Gio. Un dépassement est publié comme écart.

## 10. Modifications

| Date | Commit | Modification | Motif |
|---|---|---|---|
| 2026-12-07 | `8789c44` | version initiale | — |
| 2026-12-07 | (ce commit) | témoin SQLite : 3.54.1 de Node 24 au lieu de 3.46 de Python ; requêtes traduites dans `tools/bench/sqlite_queries.py`, sauf m4, o1, o3 et o4 (sens différent, motifs publiés) | Node lit le zstd des fichiers Lichess, Python 3.13 non ; aucun résultat de mesure n'existait encore |
