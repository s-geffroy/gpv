# Explorateur non filtré (EXP01, profil Desktop) — S3.5

`gpv explore BASE FEN [--include-setup] [--dedup-links] [--exact] [--move SAN] [--limit N] [--offset N]` (`Base::explore`) répond en JSON pour une position P, sur les versions actives de la génération épinglée.

## 1. Ce qui est publié

**Pour la position**
- `games` : nombre de parties distinctes qui passent par P ;
- `ended` : nombre de parties terminées en P ;
- `setup` : nombre de parties dont l'état initial est P (FEN/SetUp). Elles sont **exclues par défaut** de tout le reste ; `--include-setup` les inclut (`setup_included`) ;
- `to_move`, `generation`, `source` (§3).

**Pour chaque coup joué depuis P** (`moves`, du plus joué au moins joué, puis par SAN ; `fen_after` donne la position après le coup, en quatre champs FEN, pour l'explorer à son tour)
- `san`, `uci` ;
- `games` : nombre de parties ;
- résultats séparés : `white_wins`, `draws`, `black_wins`, `unknown` (`*` et résultats inexploitables) ;
- `white_elo`, `black_elo` : moyenne des classements, avec le nombre de parties où ils sont connus (`{mean, count}`) ;
- `first_date`, `last_date` : texte de la date de la partie dont la période commence la première, et de celle dont la période finit la dernière ; `unknown_dates` ;
- `score` : score du camp au trait, en %, au dixième ;
- `performance` et `performance_games` (§2).

**Parties de référence** (`top_games`, paginées par `--limit`, 20 par défaut et 500 au plus, et `--offset` ; `next_offset`)
- Ordre : somme des deux classements décroissante, ce qui revient à leur moyenne ; les parties où un classement manque viennent en dernier. Puis la fin de la période de la date, la plus récente d'abord, et enfin l'identifiant de partie. C'est aussi `order by elo` en VQL.
- `--move SAN` restreint la liste aux parties qui ont joué ce coup depuis P.

## 2. Règles

- **Unité : la partie.** Une partie compte au plus une fois par couple (P, coup), et une fois dans `games`. C'est vrai même si elle atteint P plusieurs fois, par répétition ou par transposition interne. Si elle joue deux coups différents depuis P, elle compte une fois pour chacun.
- **Transpositions incluses.** P est une clé exacte (CH02), et non une suite de coups.
- **Variantes exclues.** Seules les occurrences jouées (I01) comptent, jamais I06 (G10).
- **Tranche de classement.** Il n'y a aucun filtre en S3.5. La règle déclarée par défaut est la moyenne des deux joueurs : c'est elle qu'utilise l'ordre des parties de référence. Les tranches configurables relèvent d'EXP02 (profil Serveur, V1).
- **Dédoublonnage optionnel (CUR02).** Avec `--dedup-links`, les parties d'une même composante de liens « même rencontre » ne forment qu'une unité. Celle-ci prend le résultat, les classements et la date de sa partie au plus petit identifiant, et la réunion de leurs coups depuis P.
- **Arrondis.** Moyennes à l'entier, au demi supérieur. Score : (gains + nulles / 2) / parties à résultat connu, au dixième de % (demi supérieur).
- **Performance.** On prend la moyenne des classements des adversaires du camp au trait, plus le `dp` FIDE (table 8.1.2) du score arrondi au centième, au demi supérieur. Seules entrent les parties dont le résultat et le classement de l'adversaire sont connus (`performance_games`). Un score de 100 % donne +800, un score de 0 % donne −800.
- **Classements.** Le classement est lu dans `WhiteElo` et `BlackElo`. Un `?`, `P` ou `p` final est admis (classement provisoire). Les valeurs `""`, `?`, `-` et `0` valent « inconnu ». Ces règles sont celles des métadonnées (S1).

## 3. Exactitude et matérialisation

L'explorateur donne toujours la même réponse qu'un calcul depuis I01 sur la génération épinglée. Deux moyens y conduisent.

**Calcul depuis I01** (`source: "I01"`). Les occurrences de P sont lues dans I01, regroupées par version. Pour chaque version, la trajectoire est rejouée jusqu'à la dernière occurrence, et le coup joué depuis P est mis en SAN canonique. Les métadonnées viennent de la version. Le coût est proportionnel au nombre de parties qui passent par P.

**Agrégats matérialisés** (`source: "materialised"`). `gpv base explorer-build DIR [--threshold N]` (`Base::build_explorer`) calcule, en un seul rejeu de toutes les versions actives, les agrégats de toutes les positions qui ont au moins `N` entrées dans I01 (5 000 par défaut). Le résultat est publié dans une nouvelle génération (table `ix_exp`, FORMAT §5.7). Chaque position matérialisée garde :
- des compteurs et des sommes, qui se soustraient exactement ;
- les dates extrêmes, avec l'identifiant de la partie qui les porte ;
- les 100 premières parties de référence, et les 20 premières par coup, avec l'indication que la liste est complète ou non.
- pour chaque coup, le nombre de fois où il a été joué depuis la position, répétitions comprises, et le nombre de parties qui y ont joué au moins un coup. Ces deux comptes servent à `count moves … by move` en VQL (`docs/VQL.md` §3.6 ter). Les agrégats construits avant le 2026-12-09 ne les ont pas : VQL ne s'en sert pas tant qu'une nouvelle construction n'a pas eu lieu.

À la lecture, ces agrégats sont mis à jour **exactement** par un delta :
- s'ajoutent les versions publiées depuis la construction, c'est-à-dire celles dont l'identifiant dépasse `watermark`, si elles sont actives ;
- se retranchent les versions rendues inactives depuis, et se rajoutent celles réactivées : on compare l'état d'activité courant à la liste enregistrée à la construction.

Ces versions sont rejouées une à une. `delta` en donne le nombre : (ajoutées, retranchées).

**Repli sur I01.** Le calcul se fait depuis I01 dans les cas suivants :
- la position n'est pas matérialisée ;
- une option autre que la pagination est demandée (`--include-setup`, `--dedup-links`, `--exact`) ;
- une purge a eu lieu depuis la construction : ses agrégats sont alors supprimés ;
- une soustraction ne peut pas être exacte, parce qu'une partie retranchée porte une date extrême ;
- la page demandée dépasse la liste de référence conservée.

Le résultat est le même ; seul le coût change.

**Ce qui n'est pas incrémental à l'écriture.** L'import et la curation n'écrivent pas les agrégats. Le delta est calculé à chaque lecture, et son coût croît avec le nombre de versions publiées ou curées depuis la construction. Une nouvelle construction le remet à zéro, et la compaction supprime les lignes de la précédente. La maintenance continue à l'écriture, avec des filtres (cadence, tranches, période), relève d'EXP02 (profil Serveur, V1).

## 4. Recette

`crates/gpv-core/tests/explorer.rs` : un corpus de 7 parties.
- **Valeurs calculées à la main** : transposition, répétition qui joue deux coups depuis P, partie terminée en P, partie posée par FEN, variante qui passe par P et ne compte pas, classements et dates partiels ; score, performance, dates extrêmes, ordre et pages des parties de référence, filtre par coup, `--include-setup`.
- **Matérialisé = I01**, comparé à chaque étape : construction ; import ultérieur, partie retirée puis réactivée (le delta est utilisé) ; retrait d'une partie qui porte une date extrême (repli) ; dédoublonnage par lien ; seconde construction, puis compaction, qui ne garde que ses lignes ; purge, après laquelle le calcul se fait depuis I01.

## 5. Oracle et mesures

### 5.1 Oracle indépendant

`tools/oracle/explorer.mjs` recalcule l'explorateur avec chess.js 1.4.0, sans aucun code partagé avec gpv. Il découpe lui-même les PGN, rejoue les lignes principales et applique les règles du §2. Les deux sorties sont comparées champ par champ : `games`, `ended`, `setup`, et pour chaque coup les résultats, les classements, les dates, le score et la performance.

Échantillon de 9 897 parties (cinq joueurs PGN Mentor), 6 positions, aucun refus :

| # | Position | Parties | Coups | I01 (`--exact`) | Matérialisé (seuil 20) |
|---|---|---:|---:|---|---|
| 1 | initiale | 9 897 | 20 | identique | identique |
| 2 | 1.e4 | 5 095 | 17 | identique | identique |
| 3 | Gambit dame refusé | 956 | 5 | identique | identique |
| 4 | Najdorf | 190 | 16 | identique | identique |
| 5 | Espagnole, noirs au trait | 1 061 | 11 | identique | identique |
| 6 | Sicilienne, 5.Nc3 à jouer | 274 | 4 | identique | identique |

Au seuil 20, la construction matérialise 763 positions en 1,5 s.

### 5.2 PGN Mentor (4 806 573 versions)

- **Réindexation I06** : 633 s. Les sources PGN Mentor ne contiennent aucune variante, donc I06 y est vide. I06 n'est mesuré que sur le corpus de recette, pas encore sur un corpus annoté réel.
- **Construction** (`explorer-build`, seuil 5 000) : 710 s, un seul rejeu ; 1 354 positions ; 15,7 Mo (+0,06 % de la base).
- **Lecture**, matérialisé contre calcul depuis I01, même réponse dans les 6 cas :

| Position | Parties | Matérialisé | Depuis I01 |
|---|---:|---:|---:|
| initiale | 4 806 573 | 65 ms | 146,8 s |
| 1.e4 | 2 607 948 | 67 ms | 78,6 s |
| Gambit dame refusé | 372 746 | 60 ms | 15,2 s |
| Najdorf | 156 613 | 65 ms | 6,3 s |
| Espagnole, noirs au trait | 247 772 | 59 ms | 10,1 s |
| Najdorf 6.Fe3 e6 | 12 178 | 53 ms | 0,9 s |

Les temps sont ceux du processus `gpv` complet (ouverture de la base comprise), à froid, sur le VPS de développement.

### 5.3 Défauts trouvés par les mesures

- **Lecture quadratique des enregistrements.** Pour relire l'enregistrement d'une version, il fallait parcourir sa source depuis le début. La réindexation de PGN Mentor a ainsi lu 5 To en 27 min. Une source non compressée est désormais lue par accès direct (`seek`), et la réindexation complète prend 633 s.
- **Insertion quadratique des parties de référence.** Le calcul depuis I01 insérait chaque partie à sa place dans une liste triée. Sur la position initiale, il ne s'achevait pas en 2 h. La liste complète est désormais triée une seule fois, et le même calcul prend 147 s.
