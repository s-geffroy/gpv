# Format de base GP-V — version 0.2 (S2.3 ; tables de curation S2.5 ; avant stabilisation)

La version 0.2 ajoute un codec par table (§4.1) et l'historique des compactions dans le manifeste (§5). Un lecteur 0.2 lit aussi les segments 0.1. Un écrivain 0.2 n'écrit que du 0.2, et le manifeste d'une base passe en 0.2 à sa première publication.

Ce document est la spécification de référence du format physique (P02, FIN07). Un lecteur doit pouvoir s'écrire à partir de lui seul.

**Garanties de compatibilité.** Avant la version 1.0, il n'y en a aucune (FIN27). Un lecteur refuse :
- toute version majeure qu'il ne connaît pas ;
- toute version mineure supérieure à la sienne.

## 1. Conventions

- Les entiers des en-têtes sont en **petit-boutiste**.
- Les **clés** des tables sont des chaînes d'octets de largeur fixe, comparées octet à octet. Un identifiant numérique y est donc écrit en **grand-boutiste**, pour que l'ordre des octets soit l'ordre des nombres.
- `varint` : LEB128 non signé, 10 octets au plus. Une valeur qui dépasse 64 bits est une erreur.
- `str` : un `varint` donnant la longueur en octets, puis les octets en UTF-8.
- Somme de contrôle : XXH3-64 (graine 0), calculée sur les octets désignés.
- Tous les compteurs, offsets et identifiants sont sur 64 bits (FIN08).

## 2. Répertoire d'une base

```
BASE/
  CURRENT                  « MANIFEST-<génération sur 20 chiffres> » suivi d'un saut de ligne
  LOCK                     verrou exclusif de l'écrivain (T01)
  manifests/MANIFEST-<g>   manifeste JSON de la génération g
  segments/<n>.gseg        segments immuables, n sur 20 chiffres
  sources/<sha256 hex>     octets d'une source tels qu'acquis (DQ06)
  seek/<sha256 hex>        copie à accès direct d'une source compressée (K09), dérivée
  tmp/                     fichiers en construction, jamais référencés
  abandoned/segments|manifests/<nom>.<horodatage>
                           fichiers mis de côté par une publication (§3.1), jamais lus
```

Un fichier publié n'est jamais modifié. Une génération est l'ensemble des segments listés par son manifeste.

**Copie à accès direct (K09).** Une source acquise en Zstandard (dump Lichess) n'a que quelques grandes trames : relire un enregistrement obligeait à la décoder depuis son début. `seek/<sha>` contient les mêmes octets décodés, découpés en morceaux de 128 Kio. Chaque morceau est une trame Zstandard indépendante, avec sa somme XXH3. Depuis K28, ces trames sont écrites au niveau 9 par la bibliothèque officielle (option `zstd-c`). Sur B-1M, les copies passent de 367 Mo à 268 Mo, et la relecture d'un morceau devient plus rapide. Le détail du format est dans `crates/gpv-core/src/store/seek.rs`. La relecture ne décode que le ou les deux morceaux qui contiennent l'enregistrement.
- C'est une donnée **dérivée** : la source reste telle qu'acquise, avec son SHA-256. Une copie absente ralentit seulement la relecture (la source est décodée comme avant). Une copie endommagée donne une erreur, jamais des octets faux.
- Elle est écrite à l'import d'une source compressée ; `gpv base seek BASE` construit celles qui manquent à une base importée avant.
- La collecte la retire avec sa source (par exemple après une purge, qui remplace la source). Ni la sauvegarde ni le paquet portable ne la portent. La restauration la reconstruit depuis les sources vérifiées, avant ses propres contrôles (K19) ; sans elle, la base restaurée relisait chaque partie en décodant sa source depuis le début.

## 3. Protocole de publication (T02)

L'écrivain procède dans cet ordre :

1. Il prend le verrou exclusif sur `LOCK` (verrou de fichier du système). Un second écrivain est refusé.
2. Il écrit chaque nouvelle source dans `tmp/`, la synchronise (`fsync`), puis la renomme `sources/<sha>`.
3. Il écrit le segment dans `tmp/`, le synchronise, puis le renomme `segments/<n>.gseg`.
4. Il écrit le manifeste `g+1` dans `tmp/`, le synchronise, puis le renomme `manifests/MANIFEST-<g+1>`.
5. Il écrit `CURRENT` dans `tmp/`, le synchronise, le renomme `CURRENT`, puis synchronise le répertoire de la base.

Une opération n'est acquittée qu'après l'étape 5.

Un import est publié par lots : un lot qui atteint son budget de mémoire est écrit comme un segment, puis publié. Une source plus grosse qu'un lot s'étend donc sur plusieurs générations. Son entrée de journal arrive avec la dernière. Si l'import est interrompu, il suffit de réimporter la même source : les enregistrements déjà publiés sont reconnus et comptés comme tels (idempotence, FIN03).

Un lecteur lit `CURRENT`, puis le manifeste qu'il désigne, puis les répertoires des segments. Il n'en rejoue aucun contenu (G08).

Les fichiers laissés par une panne (`tmp/`, sources ou segments non référencés) ne sont jamais lus. Leur collecte relève de S2.3.

### 3.1 Pannes, état d'une opération, récupération (S2.2 : T03, T05, T07, FIN09, FIN10)

**Interruption.** Une interruption à n'importe quelle étape laisse la base à la génération N, ou à N+1 si `CURRENT` a été renommé. Jamais un mélange des deux. Les fichiers déjà écrits restent sur le disque mais ne sont jamais lus : `leftovers` les liste, et `verify` comme l'import les signalent. Un verrou libéré par un plantage ne prouve rien sur l'intégrité de la base : après un tel signalement, lancer `verify`.

**Réponse perdue.** Si l'appelant n'a pas reçu la réponse d'un import, il peut en connaître l'état après réouverture. L'import est identifié par le SHA-256 de la source et son origine (`gpv base status BASE FICHIER`). Trois états sont possibles :
- `durable` : l'entrée de journal existe, avec la génération qui l'a publiée ;
- `incomplete` : une partie des enregistrements est publiée par des lots antérieurs, mais l'opération n'est pas terminée ;
- `unknown` : rien de cette source n'est durable.

Réimporter la même source termine l'opération, sans doublon.

**Erreur avec un écrivain qui survit.** Une application ne meurt pas forcément sur une erreur d'entrée-sortie. Quand une publication échoue à l'une des 5 étapes, l'écrivain reste utilisable, et une nouvelle tentative de la même opération donne les mêmes résultats qu'une base sans panne. Un test le vérifie, ainsi que la réouverture. Les identifiants réservés par la tentative ratée ne sont **jamais réutilisés** (DQ01) : la numérotation garde un trou, et les résultats ne sont égaux qu'à la renumérotation près. Seul un écrivain rouvert repart des compteurs du dernier manifeste publié. Dès que la publication de `CURRENT` a été tentée, l'écrivain adopte la génération N+1 en mémoire, même si une erreur suit : il ne republie donc jamais N+1 par-dessus une génération durable. Si `CURRENT` désigne encore N, la publication suivante (N+2) contient tout N+1 (revue du 10 décembre 2026, ROB-R1). Une opération de curation interrompue suit la même règle : elle existe entièrement (journal, état et génération) ou pas du tout.

**Place disque.** L'écrivain garde une réserve d'espace libre sur le volume (64 Mio par défaut). Avant de stocker une source, puis avant d'écrire un lot, il vérifie l'espace disponible (`statvfs`). Si l'espace manque, il refuse avec `DiskFull` avant d'écrire quoi que ce soit ; le lot en attente reste en mémoire.

**Contrôles à l'ouverture.** Les cas suivants sont refusés comme corruption, jamais lus comme autre chose :
- `CURRENT` absent, illisible ou désignant un manifeste absent ;
- un manifeste tronqué, ou dont la génération ne correspond pas à son nom ;
- une liste de segments non croissante ;
- un journal qui porte une génération future.

Une version majeure inconnue, ou une version mineure plus récente que celle du lecteur, est refusée comme `Version`. La base ne revient jamais en silence à N−1.

**Récupération explicite** (`gpv base recover BASE`) :
- sans option, la commande liste les manifestes du plus récent au plus ancien, avec ce que donne leur ouverture ;
- avec `--to G --confirm`, elle vérifie entièrement la génération G (chaque bloc, chaque source), puis rend `CURRENT` à G ;
- elle rapporte les opérations journalisées après G, qui sortent de la base ; leurs fichiers sont conservés ;
- la première écriture qui suit republie la génération G+1. Une publication ne remplace jamais un fichier : un segment ou un manifeste qui porte déjà le nom à publier (génération abandonnée, ou publication interrompue avant `CURRENT`) est d'abord déplacé dans `abandoned/`, sans changement, avec un horodatage. `leftovers` liste ces fichiers. `collect` ne les touche pas : on les supprime à la main après examen. Une purge les supprime, car ils peuvent contenir les données purgées (revue du 10 décembre 2026, ROB-R6) ;
- une génération endommagée est refusée comme cible.

**Ce qui est prouvé, et ce qui ne l'est pas** (T07) :
- **plantage du processus** : testé.
  - Une panne est injectée à chacune des 5 étapes de la publication.
  - Un vrai `SIGKILL` est envoyé à 7 instants répartis sur la durée d'un import de 6 000 parties.
  - Après chaque interruption, la base s'ouvre, se vérifie et ne recule jamais ; après réimport, elle est identique à une base construite sans plantage.
- **perte d'alimentation** : seul le modèle est décrit.
  - La durabilité repose sur l'ordre fsync des données, renommage, puis fsync du répertoire, sur un système de fichiers POSIX qui rend les renommages atomiques (ext4 et XFS sous Linux).
  - Aucune preuve sur matériel n'existe encore.
- **systèmes de fichiers réseau** (NFS, SMB) : non pris en charge, car ni le verrou ni l'atomicité n'y sont garantis.
- **Windows** : ni testé ni pris en charge pour l'instant.

## 4. Segment (`.gseg`)

```
en-tête (32 octets)
tables (régions concaténées)
répertoire
trailer (28 octets)
```

**En-tête :**

| Champ | Taille | Contenu |
|---|---|---|
| magic | 8 | `GPVSEG\0\0` |
| version majeure, mineure | 2 + 2 | `0`, `2` (`0`, `1` pour les segments anciens) |
| drapeaux | 4 | `0` (réservé) |
| numéro de segment | 8 | n |
| réservé | 8 | `0` |

**Répertoire :**
- un `varint` donnant le nombre de tables ;
- puis, pour chaque table : `str` nom, `u16` largeur de clé, `u8` codec (à partir de 0.2 seulement), `u64` nombre d'entrées, `u64` nombre de blocs, `u64` offset des blocs, `u64` offset de l'index de blocs, `u64` longueur de l'index, `u64` XXH3 de l'index.

**Trailer :** `u64` offset du répertoire, `u64` longueur, `u64` XXH3 du répertoire, puis `GEND` (4 octets).

Un lecteur contrôle, **avant toute allocation** :
- les magics et la version ;
- que chaque offset et chaque longueur restent dans le fichier ;
- les sommes de contrôle.

Il ne devine jamais une version.

### 4.1 Table triée

Une table est une suite d'entrées `(clé, valeur)`. Les clés sont strictement croissantes. Les entrées sont regroupées en **blocs** décodables indépendamment.

- **Bloc** :
  - en-tête : `u32` nombre d'entrées, `u32` longueur de la charge utile, `u64` XXH3 de la charge utile ;
  - charge utile : les entrées, encodées selon le codec de la table.
    - **0, `Plain`** : pour chaque entrée, la clé (largeur fixe), un `varint` donnant la longueur de la valeur, puis la valeur. C'est le seul codec de la version 0.1.
    - **1, `Delta`** : pour chaque entrée :
      - un `varint` donnant le nombre d'octets de clé communs avec la clé précédente du bloc (0 pour la première) ;
      - les octets restants de la clé ;
      - un `varint` donnant la longueur de la valeur, puis la valeur.
    - **2, `DeltaZstd`** : un `u32` donnant la longueur décodée, puis une trame Zstandard qui contient le bloc `Delta`. Le lecteur exige exactement cette longueur, au plus 1 Gio. Depuis K28, la trame est écrite par la bibliothèque officielle Zstandard, au niveau 3, quand GP-V est construit avec l'option `zstd-c` (par défaut sous Linux et Windows). Sans cette option, elle est écrite au niveau le plus rapide de `ruzstd`. La lecture reste faite par `ruzstd`, en Rust pur : une base se lit avec ou sans l'option.

    Un écrivain écrit en `DeltaZstd` par défaut. `Base::set_codec` (CLI : `gpv base compact DIR --codec plain|delta|delta-zstd`) impose un autre codec aux segments écrits ensuite ; une compaction complète réécrit ainsi toute la base dans un seul codec, ce qui sert à comparer les codecs (P04, `docs/BANCS-PROTOCOLE.md` §7). Un lecteur lit tous les codecs, mélangés ou non.

    La somme de contrôle porte sur la charge utile telle qu'elle est stockée, donc compressée : la corruption est détectée avant toute décompression.

  Une entrée n'est jamais coupée entre deux blocs. Un bloc qui ne contient qu'une entrée peut dépasser la taille visée.
- **Index de blocs** : pour chaque bloc, sa première clé, `u64` son offset, `u32` sa longueur totale (en-tête compris), `u32` son nombre d'entrées.

Une recherche par clé ou par préfixe fait une recherche binaire dans l'index de blocs, gardé en mémoire, puis lit un ou deux blocs.

Les nouveaux segments utilisent `DeltaZstd` pour toutes leurs tables. Le compresseur est `ruzstd` en mode « Fastest », équivalent au niveau 1 de zstd, en Rust pur.

Mesure sur un segment de PGN Mentor (605 Mo en `Plain`) : 411 Mo en `Delta`, 220 Mo en `DeltaZstd`. L'index des positions passe de 517 Mo à 171 Mo.

### 4.2 Tables d'un segment d'import

| Table | Clé (largeur) | Valeur |
|---|---|---|
| `sources` | id source (8) | §4.3 |
| `observations` | id observation (8) | `varint` source, `varint` offset, `varint` longueur, `u8` état (0 publiée, puis `varint` version ; 1 rejetée, puis `str` motif ; 2 non publiée ; 3 purgée, puis `varint` numéro de purge, S2.6) |
| `obs_by_source` | id source, id observation (16) | vide |
| `trajectories` | id trajectoire (8) | `u8` drapeaux (bit 0 : position initiale standard, FEN omise), `str` FEN initiale si le bit 0 vaut 0, `varint` nombre de coups, coups sur 16 bits |
| `traj_hash` | empreinte de trajectoire (16) | id trajectoire, `u64` |
| `versions` | id version (8) | §4.4 |
| `game_versions` | id partie, id version (16) | vide |
| `traj_versions` | id trajectoire, id version (16) | vide |
| `positions` | clé de position exacte (40, CH02) | postings : `varint` n, puis n couples (`varint` delta d'id de trajectoire, `varint` ply), triés. Après compaction, les listes d'une même clé venues de plusieurs segments sont fusionnées en une seule. |

**Coup sur 16 bits** (petit-boutiste) :
- bits 0–5 : case de départ (a1 = 0, … , h8 = 63) ;
- bits 6–11 : case d'arrivée ;
- bits 12–14 : promotion (0 aucune, 1 cavalier, 2 fou, 3 tour, 4 dame).

Un roque est noté roi-prend-tour, comme dans le modèle interne.

**Empreinte de trajectoire** : les 16 premiers octets de SHA-256 calculé sur `GPV-TRAJ-1\0`, la FEN initiale complète, `\0`, puis les coups sur 16 bits. Elle ne sert qu'à accélérer la recherche. Une correspondance d'empreinte est toujours confirmée en comparant la trajectoire décodée (identité exacte, CH05).

**Index I01** : pour chaque position de la ligne principale d'une trajectoire, y compris le ply 0 et les répétitions, une occurrence `(trajectoire, ply)`. Les versions qui partagent une trajectoire se retrouvent par `traj_versions`. Une même clé peut apparaître dans plusieurs segments ; le résultat est l'union.

### 4.3 Source

Dans l'ordre :
- empreinte : SHA-256 (32 octets) ;
- longueur : `u64` ;
- `u8` compression : 0 aucune, 1 zstd ;
- `u8` BOM ;
- `u8` encodage : 0 Latin-1, 1 UTF-8, 2 CP1252 ;
- `str` origine ;
- `str` date d'acquisition ;
- `u8` présence des droits, suivie de `str` droits si présents ;
- `u8` système de classement (0 non précisé, 1 FIDE, 2 Lichess Glicko-2, 3 national, suivi de `str` nom) ;
- `varint` n, puis n couples (`str` nom, empreinte de 32 octets) pour `derived_from` ;
- champ final facultatif (S2.6) : `varint` numéro de la purge qui a réécrit ces octets. Absent des enregistrements antérieurs, qu'un lecteur reconnaît à la fin de la valeur.

### 4.4 Version

Dans l'ordre :
- `varint` id de la partie ;
- `varint` id de la trajectoire ;
- `varint` id de l'observation ;
- `varint` génération ;
- `u8` partielle ;
- `varint` version corrigée (0 si aucune, sinon id + 1) ;
- `u8` présence de la terminaison, suivie de `str` terminaison si présente ;
- `varint` n, puis n étiquettes : `str` nom, `str` valeur décodée, `u8` sans perte.

Ne sont **pas stockés**, car on les dérive de façon déterministe :
- les métadonnées typées : `GameMeta::extract` sur les étiquettes, la terminaison, le nombre de coups et le contexte de la source ;
- les diagnostics, variantes et commentaires : ils sont dans les octets exacts de la source, relus par l'analyseur dont la version figure au manifeste.

### 4.5 Tables réservées et tables inconnues (DQ10)

**Règle générale.** Un lecteur 0.2 ignore toute table qu'il ne connaît pas. Il ne lit que les tables dont il a besoin, par leur nom. Une compaction ou une purge recopie ces tables telles quelles, entrée par entrée : pour un nom `cur_*`, la dernière génération gagne ; une clé `ix_*` présente dans deux segments est fusionnée (§5.7, depuis S3.2) ; pour les autres tables, une telle clé est refusée. Ajouter une table **sans changer le numéro de version** n'empêche donc pas un lecteur 0.2 de lire la base, ni de la compacter. En revanche, si la version mineure augmente, un lecteur plus ancien refuse toute la base (§3), même s'il n'a pas besoin de la nouvelle table. C'est vérifié par le test `store::reserved_tables`, qui ajoute une table inconnue à un segment, relit la base, vérifie les réponses et `verify`, compacte, puis retrouve la table intacte.

**Préfixes réservés.**
- `ann_` : annotations typées par demi-coup.
- `an_` : agrégats analytiques (PR6, S3 et V1).
- `ix_` : index secondaires de VQL (S3).

Aucun lecteur 0.2 n'écrit de table sous ces préfixes.

**`ann_ply` (DQ10, décodage en G6).** C'est l'emplacement des commandes d'annotation décodées : `%clk`, `%emt`, `%egt`, `%mct`, `%clkc`, `%eval`, puis `%cal`/`%csl` et les commandes inconnues, préservées.

| Élément | Contenu réservé |
|---|---|
| Clé (10 octets) | Version `u64 BE`, puis demi-coup `u16 BE` : l'annotation suit le coup de ce rang de la ligne principale (1 = premier coup) |
| Valeur | `u8` version de l'encodage des annotations (1), puis une suite d'éléments `u8` genre, `varint` longueur, charge |
| Genres prévus | 1 `%clk`, 2 `%emt`, 3 `%egt`, 4 `%mct`, 5 `%clkc` : durée en millisecondes (`varint`), suivie d'un `u8` donnant la résolution déclarée (0 seconde, 1 dixième, 2 centième, 3 milliseconde). 6 `%eval` : `u8` forme (0 pions, 1 mat), `varint` zigzag (centipions ou n de `#n`), `varint` profondeur + 1 (0 si absente). 7 `%cal`/`%csl` et commandes inconnues : `str` brut. 255 valeur mal formée : `str` brut, avec diagnostic |
| Purge | Les entrées d'une version retirée par une purge sont supprimées (`ann_ply` est pris en compte par la purge dès 0.2) |

Le texte source reste la référence (DQ06). Les valeurs typées ne servent qu'à la recherche et aux agrégats. Ce cadre peut encore changer avant G6 : tant qu'aucune base n'a été écrite avec, en changer ne demande aucune migration. Une base qui contient `ann_ply` passera au format 0.3.

## 5. Manifeste (JSON)

```json
{
  "format": "gp-v-base", "format_version": [0, 2],
  "database": "<16 octets en hex>", "generation": 12,
  "parser": "gpv-core <version>",
  "counters": [ ...9 compteurs d'identifiants... ],
  "segments": [ { "seq": 1, "file": "segments/…", "bytes": 123, "xxh3": "…" } ],
  "journal": [ { rapport d'import par opération } ],
  "compactions": [ { "generation": 25, "inputs": [1, 2], "output": 25, "input_bytes": …, "output_bytes": … } ]
}
```

**Règle de date** (`date_rule`, DQ05). Elle est fixée à la création de la base et ne change jamais, parce que les index, les faits et les totaux sont construits selon elle. `0` (ou champ absent, bases antérieures) : la date d'une partie est lue dans `Date` seulement. `1` (bases créées depuis) : quand `Date` ne donne aucune date exploitable, la date est lue dans `UTCDate`. Pour passer une base à la règle 1, on la reconstruit (nouvel import).

Le JSON est retenu pour le manifeste, qui est petit et lu par des outils externes (P01 l'admet s'il est justifié). Les parties, elles, ne sont jamais stockées en JSON.

## 5.1 Compaction et collecte (S2.3 : T04, FIN10)

**Compaction** (`gpv base compact BASE [--segments N,…]`) :
- avec `--segments`, elle fusionne les segments choisis en un nouveau segment, table par table, par fusion triée de curseurs qui ne gardent qu'un bloc en mémoire ;
- sans `--segments` (K19), elle réécrit tous les segments en autant de segments que la machine a de cœurs, chacun d'au moins 64 Mio : des groupes de segments consécutifs de tailles voisines, chaque groupe publié comme sa propre compaction. Les lectures qui parcourent les segments en parallèle gardent ainsi leurs fils ; avec un seul segment, les recherches de position de B-1M étaient 1,5 à 1,9 fois plus lentes. Une interruption entre deux groupes laisse une base valide, dont une partie seulement est compactée. L'ordre des segments ne change aucune réponse, puisqu'une clé n'apparaît en double que dans les tables fusionnées (`positions`, `ix_*`) ou horodatées (`cur_*`) ;
- une même clé ne peut apparaître dans plusieurs segments que dans `positions` : ses listes sont alors fusionnées. Partout ailleurs, une clé en double est une corruption, et la compaction est refusée ;
- les identifiants et les réponses ne changent pas, ce que vérifient les tests et une base réelle ;
- elle est publiée comme une génération, selon le protocole du §3, par l'écrivain unique, qui tient le verrou pendant toute l'opération ;
- avant de commencer, elle vérifie qu'il y a sur le disque la place des segments d'entrée, plus la réserve ;
- elle est déclenchée à la main ; aucune compaction automatique pour l'instant.

**Collecte** (`gpv base collect BASE [--keep G] [--confirm]`) :
- les G dernières générations sont retenues (2 par défaut, au moins la génération courante) ;
- sont collectables :
  - les segments qu'aucun manifeste retenu ne référence ;
  - les sources qu'aucun segment retenu ne déclare, y compris parmi les `derived_from`, et leurs copies `seek/` ;
  - les manifestes non retenus ;
  - le contenu de `tmp/` ;
- sans `--confirm`, la commande ne fait que lister ;
- si un manifeste retenu est illisible, rien n'est collecté (FIN10).

Un lecteur déjà ouvert sur une génération collectée continue de lire, parce que ses fichiers restent ouverts (sémantique Unix). En revanche, aucun registre des lecteurs n'existe encore : choisir G pour couvrir les lecteurs en cours.

## 5.2 Sauvegarde et restauration (S2.4 : T06, FIN11)

**Périmètre.** Une sauvegarde contient une génération, celle du lecteur qui la fait, avec tout ce dont elle dépend :
- son manifeste, donc tout son journal d'opérations et de compactions ;
- ses segments ;
- toutes les sources qu'elle déclare, y compris les fichiers dont une source dérive.

Elle ne contient pas les générations antérieures, ni les fichiers non référencés.

**Disposition.** Le répertoire a la même disposition qu'une base, plus `BACKUP.json`. Ce fichier d'inventaire est écrit en dernier et contient :
- `format` (`gp-v-backup`), `version` (1), `database`, `generation`, `created` ;
- `files` : pour chaque fichier, son chemin relatif, sa taille et son SHA-256 ;
- `results` : les réponses attendues, à savoir les compteurs de la base, plus une empreinte SHA-256 calculée sur un échantillon déterministe :
  - environ 1 000 positions prises à intervalles réguliers dans l'index, avec toutes leurs occurrences ;
  - environ 1 000 versions prises à intervalles réguliers parmi les identifiants, avec leurs octets exacts.

**Sauvegarde** (`gpv base backup BASE DEST`) :
- `DEST` est un nouveau répertoire, hors de la base ;
- les segments sont copiés par les descripteurs ouverts avec la génération. Une publication, une compaction ou une collecte pendant la copie ne change donc pas ce qui est copié ;
- le manifeste copié est celui que le lecteur a lu ;
- chaque source est ouverte au moment de sa copie, jamais toutes à la fois : une base en compte des milliers. Ce n'est pas un risque, car une source ne quitte une base que par une purge ;
- chaque segment est contrôlé contre la somme de son manifeste, et chaque source contre son SHA-256. Un fichier endommagé n'est jamais sauvegardé : la sauvegarde échoue ;
- le répertoire est construit sous un nom temporaire, puis renommé quand il est complet.

**Contrôle sur place** (`gpv base verify-backup BACKUP`) : l'inventaire est lisible, chaque fichier est présent avec sa taille et son SHA-256, et aucun fichier n'est hors inventaire.

**Restauration** (`gpv base restore BACKUP DEST`). Elle se fait toujours dans un nouveau répertoire, en quatre étapes :
1. copie de chaque fichier, contrôlé contre l'inventaire ; un chemin qui sort de la sauvegarde est refusé ;
2. ouverture de la base, puis `verify` complet ;
3. recalcul des réponses de l'échantillon et comparaison avec `results` ;
4. seulement ensuite, renommage vers `DEST` (activation).

À la moindre différence, le répertoire temporaire est supprimé et `DEST` n'est pas créé.

**Pertes couvertes, et hypothèses** (FIN11) :

| Perte | Ce qui protège | État |
|---|---|---|
| Processus (plantage, `SIGKILL`) | protocole de publication (§3.1) | testé |
| Conteneur | la base vit sur un volume nommé, hors du conteneur | démontré : chaque commande de développement tourne dans un conteneur jetable, recréé à chaque appel |
| Corruption logique, fausse manœuvre, collecte excessive | sauvegarde vérifiée, puis restauration | testé, y compris sur la base PGN Mentor |
| Disque ou hôte | une sauvegarde **sur un autre disque ou un autre hôte** | **non essayé** : la machine de développement n'a qu'un disque ; à prévoir par l'exploitant |
| Alimentation | ordre fsync puis renommage (§3.1) | modèle seulement, sans preuve sur matériel |

Un instantané de volume, une copie d'un volume actif sans coordination, ou le retour à une ancienne image, ne valent pas restauration garantie. Seule une restauration passée par `gpv base restore` en est une.

## 5.3 Curation persistée (S2.5 : CUR01–CUR05, DSK01)

Les règles sont celles du modèle de référence en mémoire (`curation.rs`) :
- rien n'est fusionné physiquement et aucun identifiant n'est réattribué ;
- chaque opération porte la génération sur laquelle elle a été préparée, et elle est refusée (`Stale`) si cette génération n'est plus la courante, ou si un lot est en attente ;
- chaque opération publie **une génération**, avec **une entrée** du journal chaîné par SHA-256.

**Édition sans réécriture (DSK01).** Une opération écrit un petit segment de tête et ne réécrit jamais un segment existant. L'état modifiable vit dans des tables `cur_*`, dont chaque valeur commence par `u64 LE génération` puis `u8` (0 présent, 1 retiré), suivis de la charge utile. Pour une clé, la valeur lue est celle de la génération la plus haute parmi tous les segments, et la compaction ne garde qu'elle (les retraits restent des pierres tombales). L'ouverture ne rejoue rien (G08).

| Table | Clé | Charge |
|---|---|---|
| `cur_entity` | genre `u8` (0 joueur, 1 événement) + id `u64 BE` | vide |
| `cur_policy` | 16 premiers octets du SHA-256 de l'espace de noms | `str` espace, `u8` (1 = refus) |
| `cur_ext_entity` | entité (9 octets) + empreinte de l'identifiant (16) | `str` espace, `str` valeur |
| `cur_ext_id` | empreinte (16) + entité (9) | vide |
| `cur_link` | id de lien `u64 BE` | JSON du lien (génération de retrait comprise) |
| `cur_alias` | entité joueur (9) + empreinte du nom normalisé (16) | JSON de l'alias : nom tel que donné, genre (`Primary`, `Variant`, `Transliteration`, `Former`, `Other`), source. Au plus un `Primary` par joueur (DQ04) |
| `cur_alias_name` | empreinte du nom normalisé (16) + entité (9) | vide : recherche des joueurs par nom |
| `cur_link_entity` | entité (9) + lien (8) | vide, retiré avec le lien |
| `cur_attr` | version (8) + couleur `u8` + rang `u32 BE` | joueur `u64 BE` |
| `cur_attr_player` | joueur (8) + clé de mention (13) | vide |
| `cur_active` | partie `u64 BE` | version active (varint) ; retrait = partie retirée. Sans entrée, la première version est active |
| `cur_vstate` | version `u64 BE` | `u8` 1 active, 0 inactive ; sans entrée, active |

Entité sur 9 octets : genre (0 joueur, 1 événement, 2 partie, 3 source), puis id `u64 BE`. Empreinte d'un identifiant externe : 16 premiers octets du SHA-256 de `espace 0x00 valeur`.

Deux tables ne relèvent pas de l'état modifiable :
- `cur_journal` : la clé est le numéro d'entrée `u64 BE`, la valeur le JSON de l'entrée, avec une clé unique. Le manifeste porte `curation_seq` (nombre d'entrées) et `curation_hash` (empreinte de la dernière). La lecture contrôle le nombre d'entrées, la chaîne et la dernière empreinte ;
- `hdr_external` : écrite à l'import, elle indexe les identifiants externes tirés des en-têtes (par exemple l'identifiant Lichess). La clé est l'empreinte (16) suivie de la version (8), la valeur `str` espace, `str` valeur. `find_external` ne retient une partie que par sa version active.

**Noms documentés et ambiguïté (DQ04).**
- Un joueur porte des noms documentés, chacun avec son genre et sa source (`add_alias`, `remove_alias`, opérations journalisées).
- Le nom normalisé (NFC, espaces réduits, `meta::normalize_name`) sert à la recherche ; il n'est jamais une identité.
- Un homonyme est signalé, jamais refusé.
- `name_report` (commande `gpv base name`) donne, pour un nom :
  - les joueurs qui le documentent ;
  - les côtés de parties qui l'écrivent, avec leur attribution ;
  - les joueurs candidats ;
  - le nombre de côtés non attribués ;
  - `ambiguous` (plus d'un candidat).

  Rien n'est tranché. En 0.2, les côtés sont trouvés par un parcours des versions : l'index par nom vient avec S3.
- Une purge d'un joueur efface ses noms (lignes, journal, recherche d'effacement), comme ses identifiants externes.

**Vue curée (CH07).** `export_curated` (commande `gpv base export BASE PARTIE [--annotated] [--links]`) régénère la **version active** d'une partie :
- chaque mention attribuée est écrite avec le nom de référence du joueur : son nom `Primary`, ou celui d'un joueur lié par `SameEntity` si la portée le demande ;
- l'en-tête reçoit les étiquettes `GpvGame`, `GpvVersion`, `GpvWhitePlayers`, `GpvBlackPlayers` (`?` pour une mention non attribuée) et `GpvLinkedGames` (parties atteintes par les liens actifs de la portée) ;
- une partie retirée n'a pas de vue ;
- les octets source ne changent jamais.

**Corrections (CUR04).** Une correction est importée en mode strict comme une nouvelle version de la partie visée (`corrects`), avec sa propre source. Elle est refusée si l'entrée n'est pas exactement une partie valide. La version d'origine reste lisible. La recherche de positions ne rend que les versions actives : celles que `cur_vstate` marque inactives sont écartées.

**Segments de tête bornés.** Chaque segment garde un descripteur ouvert et coûte une recherche. Après une opération de curation, si plus de 64 segments de moins de 16 Mio existent (`set_head_limit`), une compaction (§5.1), publiée comme sa propre génération, fusionne les plus récents **par paliers de taille** : elle s'arrête avant un segment plus de 4 fois plus gros que ce qu'elle a déjà retenu. Chaque fusion retire au moins un segment, ce qui borne leur nombre. Chaque octet n'est réécrit qu'un nombre logarithmique de fois, au lieu de l'être à chaque fusion. La première règle, qui fusionnait tous les segments de tête, réécrivait tout l'historique de curation à chaque fusion : 8,2 Ko écrits par édition sur 10 000 éditions, contre 1,9 Ko sur 1 000. Un échec de cette fusion laisse la base valide : il est conservé (`housekeeping_error`) et la fusion est retentée à l'opération suivante.

**Ce que garantit la chaîne du journal.** Chaque entrée contient l'empreinte de la précédente, et le manifeste garde le nombre d'entrées et la dernière empreinte. Toute modification, suppression ou insertion d'une entrée est donc détectée, **à condition de comparer avec une tête de confiance** : une empreinte notée ailleurs, une sauvegarde ou une copie chez un tiers. Quelqu'un qui peut réécrire à la fois les segments et le manifeste peut recalculer toute la chaîne : elle ne prouve ni l'auteur ni l'authenticité. Pour cela, il faudrait signer la tête du journal, ce qui est prévu avec les deltas signés (PKG02).

**Rejeu (CUR05).** `gpv base journal` exporte le journal en JSONL. `gpv base replay BASE JOURNAL [--sources AUTRE]` le rejoue sur une base qui a reçu les mêmes imports. Chaque opération doit redonner les identifiants enregistrés, et les sources des corrections sont relues par leur SHA-256. Un journal dont la chaîne est rompue est refusé. Les générations du journal rejoué sont celles de la base cible.

## 5.4 Purge physique (S2.6 : FIN24, FIN25, AT42)

`Base::purge` (commande `gpv base purge`) efface des données personnelles de **tous les fichiers gérés par la base**. Une requête désigne des identifiants internes :
- **un côté d'une version** (`Side { version, color }`) : le nom devient `?` (anonymisation) ou un jeton `P<purge>-<n>`, stable dans la purge (pseudonymisation). Une donnée pseudonymisée reste personnelle au sens du RGPD (art. 4(5)). L'étiquette `<Côté>FideId` et l'identifiant d'en-tête qui en dérive (`hdr_external`) sont retirés, et l'Elo aussi sur demande (`--drop-elo`). Sur demande aussi (`--drop-timestamp`), l'horodatage de la partie : étiquettes `UTCDate`, `UTCTime` et `Time`, dans la fiche comme dans les octets de la source. `Date` reste (FIN24 (ii) ; revue du 10 décembre 2026, FON-C4) ;
- **une partie entière** (`Game`) : toutes ses versions, leurs liens et leur état de curation, sa trajectoire si aucune autre version ne l'utilise (avec ses entrées de l'index de positions), et les octets de ses enregistrements. Ses observations restent, à l'état 3 « purgée », pour que l'identifiant ne soit jamais réattribué ;
- **une entité joueur** (`Player`) : ses identifiants externes, et le texte libre des liens qui la touchent ;
- **un enregistrement non publié** (`Record`, désigné par son numéro d'observation) : rejeté à l'import, ou laissé de côté par un import strict interrompu. Aucune requête ne le voit, mais ses octets sont dans la source. Il est effacé en entier, avec le motif de son rejet, et passe à l'état 3 « purgée » (revue du 10 décembre 2026, FON-C3).

La CLI trouve les côtés par le nom exact (`--name`), au moment de la commande. Elle trouve aussi les enregistrements non publiés qui contiennent ce nom en mots entiers, dans une étiquette ou un commentaire, quel que soit l'encodage (`Base::records_named`). `--record N` en désigne un par son numéro, celui que donne `gpv base rejects`. Le nom ne figure ni dans le rapport ni dans le journal de purge. Sans `--confirm`, elle se contente de compter ce qui est désigné.

**Déroulement.** Rien n'est publié avant que tout soit calculé. Les sources réécrites sont écrites en premier ; une purge interrompue les laisse comme fichiers orphelins, que la collecte retire :
1. **Sources.** Les enregistrements concernés sont masqués **à longueur constante** : `?` sur les valeurs et sur chaque occurrence du nom dans l'enregistrement (commentaires compris), espaces sur un enregistrement purgé en entier. Les offsets des autres observations restent donc valides. La source est relue et réécrite par morceaux de 1 Mio, une source à la fois : la mémoire ne dépend pas de sa taille. Elle est stockée sous sa nouvelle empreinte, marquée `purged_by`. Une source compressée le reste (une trame Zstandard par morceau, avec sa copie d'accès direct). Ses fichiers d'origine (`derived_from`, SCID) sont abandonnés, car ils contiennent les mêmes données.
2. **Segments.** Seuls les segments qui contiennent une entrée touchée sont réécrits, par une compaction avec transformation (§5.1), puis publiés en une seule génération. L'index de positions est sondé par les clés de la trajectoire rejouée, sans être parcouru.
3. **Journal de curation.** Les entrées qui touchent une cible gardent leur numéro et leur génération, mais leurs champs libres sont réécrits : valeur d'identifiant, source d'un lien et motif deviennent `[purged …]`, et l'empreinte de source d'une correction prend la nouvelle valeur. La chaîne est recalculée à partir de la première entrée réécrite. L'ancienne et la nouvelle tête sont consignées.
4. **Collecte.** Tout fichier que la génération courante ne référence plus est supprimé, générations antérieures comprises (`collect(1)`). Une purge est irréversible.
   - La purge est durable dès que `CURRENT` la désigne. Si la collecte, la suppression de `abandoned/` ou la preuve d'effacement échouent ensuite, la purge n'est pas annoncée en échec : le rapport porte `cleanup_error`, et la commande `gpv` demande de lancer `gpv base collect`.
   - **Aucune collecte ne garde une génération antérieure à la dernière purge**, quel que soit son `keep` : n'importe quelle collecte ultérieure termine donc une purge interrompue. D'ici là, `leftovers` et `verify` listent ces anciens manifestes.
   - `recover` refuse une génération antérieure à une purge : elle ramènerait les données purgées. Pour revenir avant une purge, on restaure une sauvegarde, puis on rejoue les purges (revue du 10 décembre 2026, DATA-1, ROB-R8).
5. **Preuve d'effacement.** Chaque chaîne purgée est recherchée dans tous les fichiers gérés : segments décodés table par table, sources décodées et fichiers d'origine, manifestes, `tmp/`. Le rapport donne les fichiers et les tables où une chaîne subsiste (la liste attendue est vide), sans jamais donner la chaîne. Un nom qui figure aussi dans une partie non désignée y apparaît légitimement, comme un nom plus long qui commence de la même façon (« Dupont, A » dans « Dupont, Anne »). L'horodatage retiré par `--drop-timestamp` n'est pas recherché : d'autres parties portent la même date ou la même heure.

**Journal de purge.** Le manifeste porte `purges` : numéro, génération, mode, cibles **par identifiant interne seulement**, auteur, empreintes des sources avant et après, segments réécrits (XXH3 avant et après), tête du journal avant et après. Aucun nom n'y figure, ni empreinte de nom.

**FIN25.**
- Les octets d'avant une purge sont refusés à l'import (`Conflict`), car ils ramèneraient les données.
- `gpv base game` signale une source réécrite : ce ne sont plus les octets tels qu'acquis.
- Une sauvegarde antérieure, une fois restaurée, n'a pas les purges. `gpv base purges` exporte leur journal, et `gpv base replay-purges` les rejoue. Les identifiants étant conservés par la restauration, le résultat converge **octet pour octet** : mêmes empreintes de sources, mêmes réponses, même tête de journal.

**Limites, documentées.**
- Les copies hors de la base ne sont pas atteintes : sauvegardes déjà prises, exports, journaux d'exploitation. Les sauvegardes doivent être purgées par restauration et rejeu, ou bien détruites.
- Un lecteur déjà ouvert sur une génération antérieure garde ses fichiers ouverts jusqu'à sa fermeture.
- Un nom cité seulement dans une partie publiée dont il n'est pas un joueur (commentaire, annotateur) n'est pas désigné par `--name`. La preuve d'effacement le signale.
- Une source touchée est réécrite en entier, pas seulement les blocs concernés. Mesure sur un corpus inventé de 200 000 parties (837 Mo de texte), 1 000 parties et 200 enregistrements rejetés purgés : 8 s et 14 Mio de mémoire pour une source brute, 48 s et 21 Mio pour une source compressée. La version précédente montait à 1,6 Gio.
- Un lecteur antérieur au 14 décembre 2026 ne lit pas une base dont une purge désigne un `Record`.
- Une purge d'une source compressée faite avant cette date l'avait réécrite non compressée. Rejouée par une version plus récente, elle donne le même contenu décodé, mais une source compressée, donc une autre empreinte.
- Le coût est celui des segments touchés. Sur une base compactée en un seul gros segment, une purge réécrit ce segment.

## 5.5 Paquets portables et deltas signés (S2.6 : PKG01, PKG02, AT48)

**Fichier.** Un paquet (`.gpvp`) et un delta (`.gpvd`) ont la même structure :
- 8 octets `GPVPACK1` ;
- `u64` LE : longueur L de l'en-tête ;
- l'en-tête (JSON, L octets) ;
- puis les fichiers, bout à bout et non modifiés. Leurs offsets se comptent depuis la fin de l'en-tête.

L'en-tête contient :
- `format` (`gp-v-package`), `version` (1), `base_format` ;
- `database`, `generation` ;
- `manifest` (chemin) et `manifest_sha256` ;
- `from`, pour un delta seulement : génération N, empreinte du manifeste de N, nombre de purges de N ;
- `sources_included` ;
- `notice` : mention globale **déclarée par l'éditeur** ;
- `rights` : par source, l'identifiant, l'empreinte, l'origine, les droits **tels que déclarés à l'import** (GP-V ne déduit jamais une licence), et l'inclusion ou non des octets ;
- `purges` : nombre de purges de la génération ;
- `files` : chemin dans la base, offset, longueur, SHA-256 ;
- `signature`.

**Signature.**
- Algorithme : Ed25519 (RFC 8032), vérification stricte (`verify_strict`), crate `ed25519-dalek` 2, licence BSD-3-Clause.
- Clé secrète : graine de 32 octets, écrite en hexadécimal dans un fichier créé par `gpv base keygen` (mode 0600). Ce fichier est un secret : il reste hors de tout dépôt et de tout journal.
- Clé publique : 32 octets en hexadécimal.
- Les octets signés sont l'en-tête JSON sérialisé avec `signature` à `null`. L'en-tête contient l'empreinte de chaque fichier : la signature couvre donc tout le contenu.
- Un delta est toujours signé ; un paquet complet, sur demande.

**Paquet (PKG01).**
- Il contient le manifeste de la génération, ses segments et, sauf `--no-sources`, ses sources avec leurs fichiers d'origine.
- `Base::open` (et toute commande de lecture de la CLI) ouvre le fichier **sur place, en lecture seule, sans import** : les segments sont lus à leur offset dans le paquet.
- Sans les sources, les recherches répondent, mais la restitution des octets d'une partie échoue avec un message explicite.
- `verify` contrôle chaque fichier contre l'inventaire, puis chaque bloc.
- `gpv base unpack` en tire un répertoire de base, vérifié avant de prendre son nom, pour recevoir des deltas.

**Delta (PKG02).** `gpv base delta BASE PAQUET-N DEST --key CLÉ` contient les fichiers de M absents de N (chemin et empreinte comparés), plus le manifeste de M. `gpv base apply-delta BASE DELTA --trust CLÉ-PUBLIQUE` **refuse sans rien écrire** dans les cas suivants :
- signature absente, d'une autre clé, ou qui ne vérifie pas ;
- autre base ;
- base qui n'est pas exactement en N, génération **et** empreinte du manifeste comprises (`Conflict`). Sont donc refusés le delta pour N−1, le delta déjà appliqué et la base modifiée localement ;
- fichier dont l'empreinte diffère ;
- manifeste incohérent, segment de M ni présent ni fourni, chemin inattendu.

Si rien de cela n'arrive, il écrit les fichiers (temporaire, `fsync`, renommage), puis le manifeste de M, puis `CURRENT` (T02) : une interruption laisse N, avec au plus des fichiers orphelins. **Base N + delta = base M** : mêmes fichiers octet pour octet que M dépaquetée, donc mêmes résultats et mêmes identifiants.

**Purges (FIN25).** Le manifeste de M porte les purges intervenues depuis N. Les sources et segments réécrits voyagent dans le delta. Après l'application, si M a plus de purges que N, tout fichier que M ne référence plus est collecté : les octets purgés quittent la base du destinataire. Un paquet **déjà distribué** n'est pas atteint : c'est la limite FIN25, qui relève de l'opérateur.

**Limites.**
- Un delta se construit à partir du paquet N : l'éditeur garde ses paquets publiés.
- Une base locale doit rester en lecture, ou utiliser un espace d'identifiants séparé (FIN01), pour continuer à recevoir les deltas d'un éditeur. Cet espace séparé n'est pas encore implémenté : toute écriture locale rend donc la base inapte aux deltas.

## 5.6 Versions du format

La migration des bases du prototype GTP 0.2.0 (P07, livrée en S2.6) a été retirée par la RFC-20 : GP-V ne garde aucune rétrocompatibilité avec ce prototype.

**Versions du format GP-V avant 1.0 (FIN27).**
- Un lecteur 0.2 lit les segments 0.1 ; la compaction les réécrit en 0.2.
- Les ajouts de S2.6 sont lus par les lecteurs de S2.6 seulement : champ final `purged_by` des sources, état 3 des observations, champs `purges` du manifeste. Un lecteur antérieur refuse une base purgée (état d'observation inconnu) au lieu de mal la lire. Avant 1.0, c'est admis ; à 1.0, une telle évolution changera la version mineure.

## 5.7 Index secondaires (S3.2 : G03, I03–I05 ; S3.3 : I02 ; S3.4 : I07 ; S3.5 : I06, explorateur ; S3.7b : I08)

Les index secondaires de VQL occupent des tables `ix_` (préfixe réservé au §4.5). Ils ne sont **jamais la source de vérité** : ils restreignent les candidats d'une requête, dont le filtre est ensuite réévalué exactement sur chaque candidat (QL02). Ils ne doivent donc **jamais omettre une version** ; s'ils proposent une version en trop, ce n'est qu'un coût.

**Tables de lignes.** La clé se termine par la version (`u64 BE`).

| Table | Index | Clé | Valeur |
|---|---|---|---|
| `ix_name` | I03 | empreinte du nom normalisé (16) · couleur (`u8` : 0 Blancs, 1 Noirs) · version | vide |
| `ix_date` | I04 | premier jour de la période de la date (`u32 BE`, numéro de jour grégorien) · version | dernier jour (`u32 BE`) |
| `ix_result` | I05 | résultat typé (`u8` : 1 `1-0`, 2 `0-1`, 3 nulle, 4 `*`) · version | vide |
| `ix_elo` | I05 | couleur (`u8`) · classement (`u16 BE`) · version | vide |
| `ix_tag` | I05 | empreinte du nom d'étiquette et de la valeur normalisée (16) · version | vide |
| `ix_absent` | I08 | donnée absente (`u8`, ci-dessous) · version | vide |
| `ix_plies` | I05 (S4) | demi-coups de la ligne principale stockée (`u32 BE`) · version | vide |
| `ix_fact` | S4 | version | fiche de comptage, 34 octets (ci-dessous) |
| `ix_vplies` | S4, retirée | version | demi-coups (`u32 BE`) ; écrite par une seule construction, plus lue |

**Demi-coups (S4).** Ce sont ceux de la ligne principale stockée : pour une version partielle, le préfixe conservé, comme les lit le prédicat `plies`. `ix_plies` restreint une comparaison par intervalle de clés. Pour une version coupée, le prédicat n'est vrai que si le nombre conservé satisfait la comparaison ; il n'y a donc jamais de version omise. Une version réécrite par une purge perd ses lignes et passe dans `outside` ; elle est alors évaluée sur son enregistrement.

**Fiches de comptage (S4, `ix_fact`).** Une ligne par version, calculée à l'import avec les mêmes métadonnées que les autres index. Toutes les valeurs sont en gros-boutiste :

| Octets | Champ |
|---|---|
| 0–7 | partie (`u64`) |
| 8 | drapeaux : 1 ligne coupée, 2 Elo blanc présent, 4 Elo noir présent, 8 date exploitable |
| 9 | résultat (code de `ix_result`, 0 inconnu) |
| 10–13 | demi-coups (`u32`) |
| 14–15 et 16–17 | Elo blanc et Elo noir (`u16`, 0 si absent) |
| 18–25 et 26–33 | premier et dernier jour de la date (`i64`) |

Un comptage dont le filtre ne lit que le résultat, la date, les Elo et les demi-coups est décidé sur ces fiches, sans lire les versions. La logique à trois valeurs est la même que sur les versions. Quand l'estimation des index ne restreint pas assez (moins d'un facteur 32), la table est lue d'un seul passage ; sinon, une fiche est lue par candidat. Les versions de `outside` sont évaluées sur leur enregistrement. Le tirage de contrôle du certificat relit toujours les enregistrements, car c'est lui qui vérifie les index.

**Tables en colonnes (K20).** Ce qu'un filtre lit des fiches, des noms de joueurs et des étiquettes indexées est aussi rangé par colonne, par blocs de 4 096 versions consécutives d'un segment. Un bloc est une entrée de chaque table ci-dessous, sous la même clé de 16 octets : première et dernière version du bloc (`u64 BE` chacune). Chaque valeur commence par les versions du bloc : nombre, première version, puis écarts (`varint`). Une valeur peut ainsi être vérifiée et réécrite seule, notamment par une purge.

| Table | Valeur, après les versions |
|---|---|
| `ix_czone` | bornes du bloc : résultats présents (`u8`, bit `1 << code`, code 0 inconnu) ; pour chaque Elo, un drapeau (1 une ligne sans Elo, 2 bornes présentes) puis plus petit et plus grand (`varint`) ; pour la date, un drapeau (1 une ligne sans date, 2 bornes présentes) puis plus petit et plus grand premier jour, plus petit et plus grand dernier jour (`varint` zigzag) ; une ligne coupée (`u8`) ; plus petit et plus grand nombre de demi-coups (`varint`) ; puis, depuis K26, la *signature des noms* : nombre de mots (`varint`, une puissance de deux), les mots du filtre (`u64 LE`), puis les versions sans nom Blancs et les versions sans nom Noirs (chacune comme les versions du bloc). Une valeur plus ancienne s'arrête avant cette signature |

| `ix_ccore` | disposition fixe (K25) : octet 0, puis 2 ; versions (*versions fixes*, ci-dessous) ; parties (*larges*) ; drapeaux (`u8`, ceux de `ix_fact`) ; résultats (`u8`) ; demi-coups (*tableau*) ; Elo blancs puis noirs (`u16 LE`, 0 si absent) ; premiers jours puis derniers jours (*larges*). Disposition antérieure, encore lue : versions en `varint`, parties (`varint`), drapeaux, résultats, demi-coups (`varint`), Elo, premiers jours (écart au précédent, `varint` zigzag), derniers jours (écart au premier jour, `varint` zigzag) |
| `ix_cnames` | disposition fixe (K25) : octet 0, puis 2 ; versions (*versions fixes*) ; nombre de noms (`varint`) ; fin de chaque nom (`u32 LE`) ; noms normalisés, UTF-8, à la suite ; nombre de listes (`varint`, deux par ligne : Blancs, puis Noirs) ; taille de chaque liste (*tableau*) ; codes (*tableau*). Disposition antérieure, encore lue : versions en `varint`, noms `varint`+UTF-8, tailles et codes en `varint` |
| `ix_ct0` à `ix_ct8` | une table par étiquette indexée, dans l'ordre de la liste ci-dessous, avec la disposition de `ix_cnames` : dictionnaire des valeurs normalisées ; une liste par ligne, vide si l'étiquette est absente, vide ou `?`, sinon d'un code |
| `ix_cpos` | ce qu'atteignent les positions de la ligne principale (K23) : par ligne, le classement (`u16 LE` : rang de la ligne de la bibliothèque d'ouvertures qui nomme la dernière position nommée, plus un ; 0 aucun) ; dictionnaire des matériels atteints dans le bloc (nombre, puis chacun en `varint` : quatre bits par compte, Blancs pion, cavalier, fou, tour, dame, roi puis Noirs) ; nombre de matériels de chaque ligne (`varint`), chacun une fois ; largeur des codes (`u8`, 2 ou 4) ; codes. Écrite sans Zstandard, comme `ix_cmoves` |
| `ix_cmoves` | coups de la ligne principale (K21) : par ligne, départ de la position standard (`u8`) ; dictionnaire des coups joués dans le bloc (nombre, puis pour chacun un code `varint` = départ + arrivée·2⁶ + (promotion+1)·2¹² + pièce·2¹⁵ + roque·2¹⁸, et les cases de ses rivales en masque `varint`, bit = numéro de case) ; nombre de coups de chaque ligne (`varint`) ; largeur des codes (`u8`, 2 si le dictionnaire tient sur 16 bits, sinon 4) ; codes `u16 LE` ou `u32 LE`. Cette table est écrite sans Zstandard (codec `Delta`) : ses codes se compressent mal et leur décompression dominerait la lecture |

Encodages de la disposition fixe (K25) :
- *versions fixes* : nombre (`varint`), première version (`varint`), puis un octet. S'il vaut 0, suivent les écarts entre versions successives en *tableau* ; s'il vaut 1, un écart dépasse 32 bits et chacun est un `varint`.
- *tableau* : largeur (`u8`, 1, 2 ou 4 : la plus petite qui contient la plus grande valeur), puis les valeurs `u8`, `u16 LE` ou `u32 LE`.
- *larges* : largeur (`u8`, 4 ou 8), puis les valeurs `i32 LE` ou `i64 LE`.

**Signature des noms (K26).** C'est un filtre de Bloom des noms normalisés du bloc, à environ 10 bits par nom distinct. Chaque nom y pose 7 bits, tirés de son empreinte XXH3 64 bits : h₁ = les 32 bits bas, h₂ = les 32 bits hauts avec le bit 0 à 1, bit i = (h₁ + i·h₂) modulo le nombre de bits. Un filtre comme `player = "X"` ne lit pas la colonne des noms d'un bloc dont la signature refuse X. Sur chaque ligne de ce bloc, le test est faux, sauf quand le camp n'a pas de nom : il est alors inconnu, d'où la liste des versions sans nom. Le refus est certain, et l'acceptation ne l'est pas (environ 1 % de fausses acceptations) : le bloc accepté est lu comme avant. Une recherche par partie de nom (`~`) n'utilise pas la signature. La purge retire la signature des blocs qu'elle réécrit, pour qu'elle ne puisse plus accepter un nom purgé ; ces blocs lisent alors leurs noms. Sur B-1M, les signatures occupent 0,6 Mo.

Une valeur à disposition antérieure commence par son nombre de versions, jamais nul : l'octet 0 de tête suffit à les distinguer. Toutes les tables en colonnes sont écrites sans Zstandard (codec `Delta`). Leur lecture entière, à chaque parcours, était dominée par la décompression : plus de la moitié du temps d'une recherche par joueur sur B-1M. La disposition fixe se lit sans décoder un `varint` par nom ou par ligne. Sur B-1M, les colonnes occupent 389 Mo au lieu de 373 Mo.

Un coup suit la convention de l'échiquier (roque = le roi prend sa tour) ; pièce 0 pion à 5 roi, promotion 0 aucune puis cavalier, fou, tour, dame. Ses **rivales** sont les autres coups légaux de la même pièce vers la même case écrite (celle de la notation, g ou c pour un roque) et avec la même promotion. Un coup écrit (`move`, `contains moves`) désigne un coup joué exactement quand il correspond au coup et à aucune de ses rivales : c'est la règle de résolution de la notation, sans rejouer l'échiquier. Un test l'établit sur plus d'un million de couples position, écriture.

Les noms gardent toutes les mentions d'un camp, normalisées comme `ix_name`. Un camp sans mention est inconnu. Les bornes de `ix_czone` encadrent les lignes du bloc ; elles ne servent qu'à sauter un bloc où le filtre ne peut qu'être faux.

Un filtre qui ne lit que le résultat, la date, les Elo, les demi-coups, les noms (`white`, `black`, `player`, `=` ou `~`), les étiquettes indexées, si la couverture `column_moves` est déclarée les coups (`move`, `contains moves`, `line`), et si `column_positions` nomme la bibliothèque d'ouvertures compilée le classement (`classification`) et le matériel (`material`) est décidé bloc par bloc, en parallèle sur les cœurs. Un bloc que ses bornes excluent n'est pas lu. Sinon, seules les colonnes lues par le filtre sont décodées, et un prédicat de texte est évalué une fois par valeur distincte du bloc. La logique à trois valeurs est celle des versions. La recherche tolérante replie la valeur normalisée ; c'est le repli de la valeur elle-même (normaliser puis replier revient à replier). Une version présente dans deux blocs, après une réindexation, n'est décidée qu'une fois : les deux lignes sont identiques.

- **Comptage.** Il est décidé sur les colonnes sans lire les versions, sauf si les index restreignent à moins d'un trente-deuxième de la base un filtre que `ix_fact` suffit à décider : ce chemin-là reste plus court. Trente-deux versions décidées sont tirées au hasard et rejouées sur leur enregistrement ; un écart fait échouer la requête.
- **Page.** Les colonnes ne retiennent que les versions où le filtre est vrai ou inconnu ; la page lit et vérifie celles-là. Le certificat compte les inconnues sur les colonnes, et le tirage des versions exclues vérifie qu'aucune n'est vraie ni inconnue sur son enregistrement. Une page dont les index restreignent à moins d'un quart de la base, et sans prédicat tolérant, garde le chemin des index.
- Les versions de `outside` ne sont pas dans les colonnes ; elles sont évaluées sur leur enregistrement.
- Un bloc écrit avant `ix_cmoves` n'a pas de coups : un filtre qui en lit ignore ce bloc, et chacune de ses versions doit être décidée par un autre bloc, sinon la requête échoue et demande `gpv base reindex`.
- À la compaction, quand deux segments portent le même bloc, celui du segment le plus récent l'emporte : c'est celui qu'une réindexation vient de reconstruire.

**Totaux agrégés (S4, `ix_agg`).** Ils sont construits à partir des fiches, comme une construction de l'explorateur : à la demande (`gpv base aggregate`, `POST /v1/admin/aggregate`), et automatiquement à la fin d'un import (`gpv base import`, `POST /v1/import`, ABI, Python) quand ils manquent (jamais construits, ou purge depuis) ou que les changements depuis la construction dépassent 1 % des versions comptées (`REBUILD_RATIO`). En dessous, un comptage rattrape ces changements version par version. Rien n'est construit sur une base vide ou sans fiches (`reindex` d'abord). L'import est durable avant cette étape : un échec est signalé (`aggregate_error`), pas renvoyé comme erreur. Un chargement initial fichier par fichier reconstruit ainsi les totaux à chaque croissance de 1 % de la base, soit environ 100 fois le coût d'une construction finale (de l'ordre de 15 min pour 4,8 millions de parties). Une construction enregistre, pour cinq regroupements, le nombre de versions actives par case. Le résultat figure toujours dans le regroupement, avec en plus :

| N° | Champs regroupés |
|---|---|
| 0 | demi-coups et ligne coupée |
| 1 | Elo blanc (valeur exacte) |
| 2 | Elo noir (valeur exacte) |
| 3 | date (premier et dernier jour) |
| 4 | Elo blanc et Elo noir par tranches de 50 points |

- **Clés.** Une ligne de case a pour clé : construction (`u64 BE`) · regroupement (`u8`) · case (33 octets, voir ci-dessous) ; sa valeur est le nombre de versions (`u64 BE`).
- **Codage d'une case.**
  - résultat (1 octet) ;
  - étiquette des demi-coups (1 octet : 0 hors regroupement, 1 ligne complète, 2 ligne coupée), puis le nombre (4 octets) ;
  - pour chaque Elo, une étiquette (1 octet : 0 hors regroupement, 1 absent, 2 intervalle), puis les deux bornes (2 + 2 octets) ;
  - étiquette de date (1 octet : 0 hors regroupement, 1 sans date, 2 intervalle), puis les deux jours (8 + 8 octets).
- **Ligne de tête.** Sa clé est construction · `0xFF` · 33 zéros. Elle donne en JSON :
  - les versions inactives au moment de la construction ;
  - les versions tenues hors des cases : versions sans fiche, et versions d'une partie qui a plusieurs versions actives. Une case compte ainsi autant de parties que de versions.
- **Descripteur.** La couverture porte `aggregates: {"build", "watermark", "purges", "versions", "cells"}`.

Un `count` dont le filtre ne lit que les champs d'un regroupement additionne les cases où il est vrai, et compte à part les cases où il est inconnu. Si une borne coupe une case, par exemple `elo.white > 2700` dans la tranche 2700–2749, ce regroupement ne répond pas, et le comptage lit les fiches.

À la lecture, ce qui a changé depuis la construction est corrigé exactement :
- versions publiées depuis, réactivées ou tenues hors des cases : ajoutées une à une ;
- versions des cases désactivées depuis : retirées une à une.

Au-delà de 65 536 changements, si ceux-ci dépassent aussi le quart de la base, le comptage lit les fiches. Une purge postérieure invalide la construction. La compaction supprime les lignes des constructions antérieures.

**Données absentes (I08, S3.7b).** Une ligne par donnée qui manque à une version : 0 aucune mention des Blancs, 1 aucune des Noirs, 2 date inexploitable, 3 résultat inconnu, 4 pas d'Elo blanc, 5 pas d'Elo noir, 6 ligne principale coupée (import partiel), `16 + i` étiquette indexée n° `i` (ordre de la liste ci-dessous) absente, vide ou `?`. Un prédicat ne peut valoir « inconnu » que sur une version où manque une donnée qu'il lit : I08 permet de compter les versions inconnues d'une requête sans parcourir la base (`docs/VQL.md` §3.6 bis).

**Index des coups (I02, S3.3).** Il est indexé par trajectoire, comme les positions, et non par version.

| Table | Clé | Valeur |
|---|---|---|
| `ix_move` | signature (3) · trajectoire (`u64 BE`) · demi-coup (`u16 BE`) | vide |

La signature est formée de trois octets.
- Premier octet : `couleur·8 + pièce` (pion 0, cavalier 1, fou 2, tour 3, dame 4, roi 5).
- Deuxième octet : case d'arrivée écrite (a1 = 0 … h8 = 63). Pour un roque, c'est la case d'arrivée du roi : g1, c1, g8 ou c8.
- Troisième octet : promotion (0 si aucune ; sinon 1 + pièce).

Seuls ces éléments sont fixés par une SAN lue sans la position. Une SAN de requête sans indication de couleur interroge donc les deux couleurs. Le coup exact est ensuite vérifié par rejeu.

**Signatures de pions et de matériel (I07, S3.4).** Elles sont aussi tenues par trajectoire.

| Table | Clé | Valeur |
|---|---|---|
| `ix_sig` | trajectoire (`u64 BE`) | en-tête, puis événements |

- **En-tête** (24 octets) : pions blancs, puis pions noirs (`u64 BE`, un bit par case, a1 = bit 0). Viennent ensuite les nombres de cavaliers, fous, tours et dames des Blancs, puis des Noirs (`u8` chacun).
- **Événements** (2 octets chacun) : un octet d'opération, puis la case.
  - Octet d'opération : bit 7, dernier événement du demi-coup ; bit 6, ajout (sinon retrait) ; bit 3, Noirs ; bits 0–2, pièce (pion 0 … roi 5).
  - Un demi-coup n'écrit que ce qui change les pions ou le matériel : la pièce prise (sur sa case, en passant compris), puis le pion qui part et ce qui arrive (un pion, ou la pièce de promotion). Un roque ou un coup de pièce sans prise n'écrit rien.
- **Décodage.** Rejouer les événements donne, après chaque demi-coup marqué, un état (pions par case, nombre de pièces par type). L'ensemble de ces états est **exactement** celui des positions de la ligne principale, comme le vérifie le test `signatures_decode_to_exactly_the_states_played`. Trait, roques et prise en passant n'y figurent pas.
- **Usage.** `pattern`, `material` et `structure` parcourent la table et retiennent les trajectoires dont un état satisfait la partie du motif que la signature peut juger. Le reste du motif est vérifié par rejeu.

**Positions des variantes d'analyse (I06, S3.5, G10).** Elles sont tenues par version : une variante appartient au document, et non à la trajectoire.

| Table | Clé | Valeur |
|---|---|---|
| `ix_var` | clé de position (40) · version (`u64 BE`) · variante (`u16 BE`, rang dans le document à partir de 0) · rang dans la variante (`u16 BE`, à partir de 1) | demi-coup absolu du départ (`u16 BE`), puis les rangs des variantes englobantes et le sien (`u16 BE` chacun), de la plus externe à elle |

Une ligne est écrite par position atteinte après un coup de variante (coup nul compris). La position de départ appartient à la ligne parente et n'est pas écrite. I06 est physiquement distinct d'I01 : aucune lecture d'I01 ne voit une variante.

**Agrégats de l'explorateur (EXP01, S3.5).**

| Table | Clé | Valeur |
|---|---|---|
| `ix_exp` | construction (`u64 BE`) · clé de position (40) | agrégats de la position (JSON) |
| `ix_exp` | construction (`u64 BE`) · 40 octets nuls | versions inactives au moment de la construction (JSON) |

La construction est la génération sur laquelle `gpv base explorer-build` a été lancé. Le contenu et la mise à jour sont décrits dans `docs/EXPLORER.md`. Une compaction supprime les lignes des constructions antérieures. Une purge supprime toutes les lignes `ix_exp`, car les agrégats incluent les parties purgées ; l'explorateur calcule alors depuis I01 jusqu'à la construction suivante.

**Dictionnaires**, utilisés par les recherches tolérantes (`~`) :
- `ix_names` : empreinte → nom normalisé ;
- `ix_tags` : empreinte → nom d'étiquette, `NUL`, valeur normalisée.

**Contenu indexé.**
- Les valeurs absentes ne sont pas indexées : nom `?`, date inconnue ou invalide, résultat inexploitable, étiquette vide ou `?`. Les prédicats correspondants valent « inconnu » et ne sont jamais vrais.
- Étiquettes indexées : `Event`, `Site`, `Round`, `ECO`, `Opening`, `Variation`, `TimeControl`, `Annotator`, `Termination`.
- Empreinte : les 16 premiers octets de SHA-256 de `gpv-ix\0`, suivi des parties, chacune terminée par `\0`.

**Couverture.** Le manifeste porte `index: {"version": 1, "outside": [...], "moves": true, "sigs": true, "vars": true, "absent": true, "plies": true, "facts": true, "columns": true, "aggregates": {...}, "explorer": {...}}`.
- `moves` déclare I02 complet, `sigs` I07, `vars` I06, `absent` I08, `plies` la table `ix_plies`, `facts` les fiches `ix_fact` (S4), `columns` les tables en colonnes (K20) `column_moves` leur colonne des coups (K21), et `column_positions` la bibliothèque d'ouvertures avec laquelle `ix_cpos` a été calculée (K23) : une autre version de GP-V, dont la bibliothèque diffère, ne s'en sert pas, et `reindex` la recalcule. Sur une base antérieure, ces drapeaux sont absents : `plies` y est vérifié sur la trajectoire et les comptages lisent les versions. `gpv base reindex` ou `POST /v1/admin/reindex` construit ce qui manque.
- `explorer`, s'il est présent, décrit la construction en vigueur : `build`, `watermark` (plus grand identifiant de version inclus), `threshold`, `positions`, `purges` (nombre de purges enregistrées à la construction).
- Un indicateur absent vaut faux, par exemple dans une base indexée avant la tranche concernée. Le planificateur n'utilise alors pas la table correspondante, et `gpv base reindex` ne reconstruit que ce qui manque.
- Sans ce champ, le planificateur n'utilise pas les tables `ix_` ; les réponses restent exactes, mais sont obtenues par parcours. C'est le cas d'une base écrite avant S3.2, ou d'un manifeste réécrit par un écrivain plus ancien, qui ignore le champ et le perd.
- `outside` liste les versions dont les lignes ne sont plus exactes, parce qu'une purge a réécrit leurs étiquettes. Ces versions sont candidates de toute requête indexée.

**Écriture.**
- Une base créée en S3.2 ou après est indexée dès son premier import : chaque version publiée écrit ses lignes dans le même segment.
- `gpv base reindex DIR [--batch N]` (`Base::reindex`) indexe une base plus ancienne. Il publie les lignes par lots de `N` versions, chaque lot dans une génération ; la couverture n'est déclarée qu'avec le dernier lot. Un `reindex` interrompu laisse donc les index inutilisés, et il suffit de le relancer.

**Enregistrements non publiés (S3.7b).** Le manifeste porte `unpublished: {"source": [rejetés, non publiés, purgés], ...}`, sources non nulles seulement. Chaque import le tient à jour à la publication de son lot : l'état antérieur d'une observation réécrite est retiré, le nouveau ajouté. Une purge retire le champ ; `gpv base reindex` le recompte alors en lisant toutes les observations. Sans le champ, les comptes sont lus dans les sources dont le journal signale un rejet ou un import strict abandonné, ou dans toutes les observations après une purge.

**Compaction et purge.**
- **Compaction.** Une même clé `ix_` présente dans deux segments est fusionnée, car sa valeur est déterminée par la clé ; c'est ce qui arrive quand on réindexe une base déjà indexée. Un compacteur antérieur à S3.2 refuse ces doublons : il échoue sans rien publier, mais ne corrompt rien.
- **Purge, lignes.** Les lignes d'une version retirée ou réécrite sont supprimées ; une version réécrite est ajoutée à `outside`. Dans les tables en colonnes, chaque bloc concerné est réécrit sans ces lignes, et son dictionnaire ne garde que les textes des lignes restantes ; un bloc vidé disparaît. Les bornes de `ix_czone` sont gardées : elles encadrent encore les lignes restantes. Les lignes `ix_move` et `ix_sig` d'une trajectoire purgée sont supprimées, de même que les lignes `ix_var` d'une version purgée. Les segments concernés sont trouvés par sonde des clés recalculées, comme pour les positions.
- **Purge, dictionnaires.** Une entrée de dictionnaire propre aux versions purgées est supprimée. Une entrée qu'une version conservée utilise encore est gardée, pour que l'index n'omette rien. La preuve d'effacement la signale alors, puisque le texte est toujours présent dans ces versions.

## 6. Limites de la version 0.2, levées par les sous-tranches suivantes

- L'index de blocs de chaque table est entièrement chargé en mémoire. À 10 Md de parties, il faudra un second niveau d'index (S2.3).
- La compaction est manuelle. Une politique automatique en arrière-plan est prévue pour le profil Serveur (STR01).
- La clé de position occupe 40 octets dans chaque bloc ; le codage `Delta` puis la compression en absorbent l'essentiel. Remplacer la clé par un identifiant de position, ou partager les débuts de parties (§7 du topo VQL), est une évolution ultérieure du format.
- Lire une partie d'une source zstd décode le flux depuis son début, sauf si la base a des copies d'accès direct (`gpv base seek`). Un paquet portable n'en contient pas.
- Une source de correction refusée reste stockée sans être référencée ; elle apparaît dans `leftovers` jusqu'à la prochaine collecte.
- Un identifiant externe d'en-tête n'est indexé que pour les versions importées depuis le format 0.2 de S2.5 ; les bases antérieures doivent être réimportées ou réindexées pour que `find_external` trouve leurs parties.
