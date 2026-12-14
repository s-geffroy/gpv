# Représentations des positions et des parties (CH08)

Ce document répond à CH08 :
- décrire les rôles PR0 à PR7 et ce qui les réalise dans GP-V ;
- décrire les projections d'une représentation à l'autre et leurs conditions de réversibilité ;
- donner l'état de la qualification historique E01–E14.

PR0–PR7 sont des **rôles logiques**, pas huit copies ni huit modules. Aucune position n'est matérialisée sur disque pour elle-même : la partie est stockée comme une trajectoire, et la clé de position n'apparaît que dans l'index.

Les identifiants E01–E14 sont des critères de qualification hérités des versions antérieures de la spécification. Ils sont distincts des exigences CH01–CH09.

## 1. Rôles

| Rôle | Ce qu'il doit faire | Réalisation dans GP-V (format 0.2) | Où |
|---|---|---|---|
| **PR0** abstraite | État S d'une partie (CH03) : position P, compteurs, historique, degré de connaissance | P : plateau, trait, roques, prise en passant. Compteurs : ceux de la FEN initiale, puis recalculés. Historique : la trajectoire depuis la position initiale ; il est incomplet si la partie part d'une FEN. Ce qui en découle (répétition observée, compteur des 50 coups, état final) est établi par `facts::end_facts`, avec `Indeterminate` quand l'historique manque | `position.rs`, `facts.rs` |
| **PR1** exacte | Identité exacte d'une position (CH02) | `PositionKey`, 40 octets fixes, détaillés au tableau qui suit | `position.rs` |
| **PR2** opérationnelle | Jouer, générer les coups, tester la légalité | `cozy_chess::Board` (bitboards, MIT) | `san.rs`, `pgn/game.rs` |
| **PR3** compacte | Stocker les parties | Trajectoire : FEN initiale (omise si standard), puis les coups sur 16 bits. Les positions ne sont pas stockées | `docs/FORMAT.md` §4.2 |
| **PR4** indexable | Retrouver toutes les occurrences d'une position | Table `positions` : la clé PR1 (40 octets) donne la liste triée des couples (trajectoire, ply), en blocs `DeltaZstd` | `docs/FORMAT.md` §4.2, I01 |
| **PR5** différentielle | Passer d'une position à la suivante | Le coup lui-même (16 bits) est le différentiel. Il n'y a pas de point de reprise : une position se reconstruit en rejouant depuis le début de la trajectoire, au plus `max_plies` coups | `store/mod.rs` |
| **PR6** analytique | Agrégats et statistiques (explorer, colonnes) | **Pas encore réalisé.** Les comptes et statistiques viennent avec VQL (S3), l'explorer agrégé avec le profil Serveur (V1, RFC-10) | `docs/VQL.md`, `docs/EXPLORER.md` |
| **PR7** formelle | Texte d'échange, spécifié | FEN (champs `fen_fields`, forme textuelle `classical:1 <champs FEN>` de la clé), PGN régénéré (`pgn/export.rs`), format de stockage spécifié (`docs/FORMAT.md`) | `position.rs`, `pgn/export.rs` |

**Clé PR1.** Ses 40 octets se répartissent ainsi :
- `[0]` : version d'encodage ;
- `[1]` : famille de règles ;
- `[2..34]` : 64 quartets de cases, a1 d'abord ;
- `[34]` : trait ;
- `[35..39]` : colonnes des tours de roque (blanc court, blanc long, noir court, noir long ; `FF` si absent) ;
- `[39]` : colonne de prise en passant, seulement si une prise est légale, sinon `FF`.

L'égalité de deux positions est l'égalité de ces octets. Les empreintes qui en dérivent ne servent qu'à accélérer une recherche.

**Coup sur 16 bits (PR3).** Les bits 0–5 donnent la case de départ, les bits 6–11 la case d'arrivée et les bits 12–14 la promotion. Le roque est noté « le roi prend la tour ».

## 2. Projections et réversibilité

| De | Vers | Réversible ? | Condition, perte |
|---|---|---|---|
| Octets de la source | Partie lue (`ParsedGame`) | **Non, mais la source est gardée** | Espacement, numéros de coups, graphie des coups, lignes d'échappement `%` : la source exacte reste la référence (DQ06) |
| Partie lue | Trajectoire (PR3) | Oui | Ligne principale seulement. Les variantes, commentaires et NAG restent dans la source et sont relus depuis elle |
| Trajectoire | Positions successives (PR0, PR1) | Oui | Rejeu exact (E07) |
| Position (PR0) | Clé (PR1) | **Non** | Perd les compteurs et l'historique, par définition de l'identité (CH02). Perd la case de prise en passant quand aucune prise n'est légale : ces deux positions sont la même au sens de FIDE 9.2.3 |
| Clé (PR1) | Champs FEN (PR7) | Oui | `fen_fields` rend plateau, trait, roques (lettres Shredder si une tour n'est pas dans un coin) et prise en passant. `PositionKey::from_bytes` relit et valide la clé |
| Coup (16 bits) | Coup joué | Oui, **dans sa position** | Un coup n'a de sens que dans la position d'où il part |
| Partie lue | PGN régénéré (PR7) | **Non** | Voir le module `pgn/export.rs`. `export_game` donne la ligne principale en SAN canonique. `export_annotated` ajoute commentaires, NAG et variantes, mais pas l'échappement `%`, le texte après le résultat ni la graphie d'origine. Une relecture redonne les mêmes coups et les mêmes variantes : c'est vérifié sur 4 806 528 parties de PGN Mentor et sur 2 000 parties générées avec variantes imbriquées |
| Version d'une partie | Vue curée | **Non** | Noms des entités et liens appliqués, version active. La source n'est jamais modifiée (CH07, `Base::export_curated`) |

## 3. Qualification E01–E14

Les chiffres viennent des mesures déjà publiées, sur la base PGN Mentor : 4 806 528 parties, 345 522 277 occurrences de positions. Ce qui n'a pas été mesuré est dit tel quel.

| Critère | État | Valeur ou constat |
|---|---|---|
| E01 taille moyenne | mesuré | Clé : 40 octets fixes. Coup : 2 octets. Base complète après compaction : 5,3 Go, soit environ 1 100 octets par partie, sources exactes comprises |
| E02 taille par phase | **non mesuré** | La clé et le coup ont une taille fixe, qui ne dépend pas de la phase. La taille de l'index par phase reste à mesurer |
| E03 encodage | mesuré globalement | Import complet en 53 min (lecture, rejeu et écriture), environ 1 500 parties par seconde sur un cœur. L'encodage n'a pas été mesuré seul |
| E04 décodage | mesuré globalement | `verify` complet en 98 s. Pas de mesure isolée |
| E05 égalité exacte | vérifié | Égalité d'octets de la clé. `gpv base check` : 253 081 positions et 378 617 occurrences contre un calcul indépendant, sans écart |
| E06 position partielle | **non réalisé** | Recherche par motif ou par cases : S3 (VQL) |
| E07 reconstruction | vérifié | Rejeu de la trajectoire. Oracle chess.js indépendant : 2 000 parties générées et 9 897 réelles ; les 45 rejets de PGN Mentor sont aussi refusés par chess.js |
| E08 accès disque aléatoire | mesuré | Position absente : 1 ms. Position fréquente : 0,23 à 0,35 s. Position initiale : 1,81 s |
| E09 RAM | mesuré | Import : 1,04 Go au maximum. Compaction : 151 Mo au maximum. En lecture, seuls les index de blocs sont gardés en mémoire |
| E10 index | vérifié | I01 exact (voir E05) |
| E11 réversibilité | documenté | §2 ; les sources sont conservées octet pour octet (DQ06) |
| E12 échelle | partiel | 4,8 M parties mesurées. 100 M (V1, Lichess) et 1 Md (V2) restent à qualifier |
| E13 licences | vérifié (dépendances directes) | MIT : cozy-chess, ruzstd, twox-hash. MIT ou Apache-2.0 : serde, serde_json, sha2, getrandom. BSD-3-Clause : ed25519-dalek. (MIT ou Apache-2.0) et Unicode-3.0 : unicode-normalization (tables Unicode). Aucun code GPL. Les dépendances transitives restent à auditer avant la publication (MNT). Contrôle de similarité F02 : `docs/F02-SIMILARITE.md` |
| E14 maintenance et portabilité | partiel | Rust stable, dépendances en Rust pur (aucun code C), format documenté (`docs/FORMAT.md`). Windows n'est pas encore testé |

## 4. Choix figés pour la première génération

- Pas de matérialisation des positions : l'index (PR4) suffit à les retrouver, et la trajectoire (PR3) à les reconstruire.
- Une seule clé exacte (PR1). Aucune empreinte n'est utilisée comme identité.
- PR6 (analytique) est différé à S3 et V1 : il ne change pas le format, car ce sont de nouvelles tables qu'un lecteur 0.2 ignore (voir `docs/FORMAT.md` §4.5).
