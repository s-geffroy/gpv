# Bancs B01–B07 : résultats de la campagne du 7 au 8 décembre 2026

Ce document présente les résultats de la campagne définie dans `docs/BANCS-PROTOCOLE.md`, protocole enregistré avant toute mesure (commit `8789c44`, journal au §10).

Les données brutes sont dans `work/s4/bench/results/*.jsonl`, hors Git. Elles ont été produites par `tools/bench/campaign.sh` au commit `91a1487`, entre 2026-12-07T12:40Z et 2026-12-08T02:15Z.

Aucun nom de joueur n'est publié (B01).

**Statut : VPS, indicatif.** La machine est partagée, et d'autres applications l'ont chargée pendant toute la campagne : la charge moyenne observée allait de 6 à 11 pour 4 processeurs virtuels. Les temps sont donc des ordres de grandeur. Les écarts de moins d'un facteur 2 entre deux séries mesurées à des heures différentes ne sont pas significatifs (§5). En revanche, les tailles, les comptes et l'exactitude ne dépendent pas de la charge.

## 1. Corpus (B01)

Le corpus est formé des parties « standard rated » de Lichess, de janvier à juillet 2013, sous licence CC0. Les empreintes SHA-256 des fichiers sont celles que publie Lichess.

| | Valeur |
|---|---|
| Fichiers | 7, soit 185 234 354 octets en `.pgn.zst` et 965 195 517 octets de PGN décodé |
| Enregistrements | 1 259 487, tous publiés : 0 rejet, 0 partie coupée, 0 position de départ FEN |
| Demi-coups par partie | médiane 63, p90 112, p99 160, maximum 382, moyenne 67,5 |
| Cadences (estimation Lichess) | blitz 493 499 ; rapide 395 960 ; bullet 337 836 ; classique 29 000 ; sans cadence 3 192 |
| Résultats | 1-0 : 642 938 ; 0-1 : 575 593 ; nulle : 40 956 |
| Doublons | 0 enregistrement identique ; 8 759 suites de coups répétées à l'intérieur d'un même mois |

**Particularité des dumps 2013.** Ils n'ont pas d'étiquette `Date` : la date de chaque partie est dans `UTCDate`. GP-V lit la date dans `Date` seulement (§3.3 de `docs/VQL.md`). Toutes les dates du corpus sont donc **inconnues** pour GP-V (§6).

**Exactitude (K11).** Chaque enregistrement a été rejoué par chess.js 1.4.0, qui utilise un décodage zstd indépendant. Résultat : **PASS sur les 7 fichiers**, avec 0 écart de position, 0 refus de chess.js et chaque octet couvert.

| Mois | Parties | Positions comparées |
|---|---|---|
| 2013-01 | 121 332 | (passe de S1) |
| 2013-02 | 123 961 | 8 458 061 |
| 2013-03 | 158 635 | 11 015 978 |
| 2013-04 | 157 871 | 10 840 334 |
| 2013-05 | 179 550 | 12 311 657 |
| 2013-06 | 224 679 | 15 256 064 |
| 2013-07 | 293 459 | 19 915 015 |

## 2. Comptes de la base B-1M (F04)

Les cinq imports donnent des comptes identiques.

| | Valeur |
|---|---|
| Identités publiées (versions) | **1 259 487**, au-dessus du seuil de 1 M |
| Observations | 1 259 487 |
| Trajectoires (suites de coups distinctes) | 1 247 303 |
| Positions distinctes | 72 727 555 |
| Occurrences de positions | 86 005 841 |
| Rejets | 0 |
| Sources | 7, soit 185 234 354 octets conservés tels quels |

## 3. Import (B02, W01) et mémoire (A08)

| Import | Durée | CPU | Pic RSS |
|---|---|---|---|
| 1 | 518 s | 518 s | 1 820 Mio |
| 2 | 519 s | 519 s | 1 820 Mio |
| 3 | 523 s | 522 s | 1 820 Mio |
| 4 | 502 s | 501 s | 1 820 Mio |
| 5 | 507 s | 506 s | 1 820 Mio |

- **Débit** : médiane 518 s, soit environ **2 430 parties par seconde**, ou 1,9 Mo de PGN décodé par seconde, sur un seul cœur. L'écart entre répétitions est de ±2 %.
- **Mémoire (A08)** : le pic est de 1,8 Gio, sous le budget de 8 Gio. Aucun processus de la campagne ne l'a dépassé : le maximum hors import est de 413 Mio, atteint par un lecteur de W10.
- **Réimport** du fichier de juillet dans B-1M : 2 s, **rien de nouveau publié**. La génération avance, mais les comptes ne bougent pas.
- **Ouverture** d'une base, cache vidé : médiane 0,050 s, maximum 0,059 s, sur 10 répétitions.

## 4. Requêtes (B03, W02–W07)

Les requêtes de `tools/bench/queries.tsv` ont été mesurées sur B-1M telle qu'importée (codec C2) : 30 mesures à chaud et 10 à froid chacune. Les **250 mesures à froid sont vérifiées** : moins de 1 % des pages de la base étaient en mémoire avant chaque mesure, contrôlé par `mincore`. Les durées sont celles de la requête, en secondes.

| Id | Requête | Résultat | Chaud p50 / p95 | Froid p50 / p95 |
|---|---|---|---|---|
| d1 | joueur fréquent, page de 20 | 20 lignes | 0,18 / 0,19 | 0,64 / 0,71 |
| d2 | joueur rare | 1 | 0,19 / 0,21 | 0,70 / 0,88 |
| d3 | joueur absent | 0 | 0,18 / 0,19 | 0,68 / 0,81 |
| d4 | `event ~ "blitz"` et date possible en mars | **0** (dates inconnues, §6) | 8,1 / 8,6 | 8,3 / 9,5 |
| d5 | compte d'un joueur fréquent | 3 784 | 0,27 / 0,28 | 0,79 / 0,84 |
| p1 | compte d'une position fréquente | 112 766 | 6,1 / 7,3 | 6,3 / 7,3 |
| p2 | compte d'une position rare | 1 | 0,013 / 0,016 | 0,045 / 0,051 |
| p3 | position absente | 0 | 0,041 / 0,055 | 0,042 / 0,050 |
| p4 | position fréquente, page de 20 | 20 lignes | 0,27 / 0,33 | 0,29 / 0,31 |
| s1 | suite de coups fréquente | 9 624 | 3,6 / 4,1 | 4,2 / 4,6 |
| s2 | suite rare | 1 | 1,4 / 1,6 | 3,6 / 5,8 |
| s3 | suite absente | 0 | 0,24 / 0,26 | 0,53 / 0,60 |
| s4 | ligne depuis le début, page de 20 | 20 lignes | 0,27 / 0,36 | 0,30 / 1,05 |
| m1 | Elo, résultat et ligne | 89 547 | 7,0 / 8,0 | 7,3 / 7,8 |
| m2 | joueur, suite et date | 0 | 1,5 / 2,3 | 1,6 / 2,0 |
| m3 | joueur rare et Elo ≥ 2900 | 0 | 0,29 / 0,34 | 0,97 / 1,04 |
| m4 | Elo et matériel exact atteint, page | 20 lignes | 2,5 / 2,9 | 3,5 / 4,6 |
| o1 | classement ECO calculé C60 | 5 553 | 3,7 / 4,4 | 4,1 / 4,4 |
| o2 | coups joués après 1.e4 (statistiques) | 765 109 occurrences | **50 / 69** | 54 / 63 |
| o3 | nom d'ouverture rare | 570 | 0,59 / 0,83 | 1,5 / 1,7 |
| o4 | continuations sur 3 coups, page | 20 lignes | 1,1 / 1,3 | 1,2 / 1,6 |
| t1 | toutes les parties | 1 259 487 | 0,001 / 0,005 | 0,005 / 0,006 |
| t2 | 1-0 et Elo blanc ≥ 1800 | 133 145 | 0,006 / 0,010 | 0,009 / 0,010 |
| t3 | plus de 80 demi-coups et nulle | 34 464 | 0,003 / 0,005 | 0,004 / 0,005 |
| t4 | date certaine fév.–avr. et Elo noir < 1400 | **0** (dates inconnues) | 3,5 / 4,1 | 3,9 / 4,3 |

**Relecture d'une partie (W08)** : on demande le PGN de 200 versions tirées au hasard (graine 42), en 3 passes. Avec C2, il faut 0,78 s en médiane et 2,0 s au p95. La cible indicative K09 est de 5 ms : elle est **manquée d'un facteur 150**. La cause est connue : une source conservée en `.zst` est décodée depuis son début jusqu'à la partie demandée (§7).

## 5. Codecs (P04, AT21)

B-1M a été copiée puis entièrement compactée avec chacun des codecs. Les réponses sont identiques aux décomptes de C2 sur toutes les requêtes. Pour chaque requête, toutes les mesures à froid sont vérifiées.

| Variante | Disque total | Compactage | Classes W02 à W07, p95 chaud (s) | Relecture W08 p50 |
|---|---|---|---|---|
| C0 `plain`, compactée | 6 108 Mo | 123 s | 8,6 · 7,3 · 3,5 · 6,1 · 33 · 1,9 | 0,43 s |
| C1 `delta`, compactée | 3 750 Mo | 94 s | 6,9 · 5,5 · 3,0 · 6,1 · 160 · 9,2 | 2,7 s |
| C2 `delta-zstd`, compactée | 2 178 Mo | 887 s | 45 · 48 · 27 · 34 · 183 · 5,9 | 1,7 s |
| C2 telle qu'importée (7 segments) | 2 155 Mo | — | 8,2 · 6,5 · 3,8 · 7,3 · 59 · 3,9 | 0,78 s |

**Lecture.**
- **C2 compactée est 5 à 7 fois plus lente que C2 importée**, sur toutes les classes, à taille égale. Ce n'est pas un effet de la charge : l'écart est constant d'une requête à l'autre et d'un état du cache à l'autre. Un compactage en C2 dégrade donc la base, ce qui est un **défaut à corriger**. Piste : un unique segment avec des blocs Zstandard trop gros, à vérifier.
- Les écarts entre C0, C1 et C2 importée sont, pour la plupart, inférieurs au bruit de la machine. Exceptions : W06 et W07 en C1, mesurés vers 21 h, au plus fort de la charge.
- **Règle FIN20.** Aucun codec ne reste à moins de 10 % du plus rapide sur toutes les classes. Le choix **n'est donc pas tranché par cette campagne**. Le défaut actuel C2 (base importée) est **maintenu à titre provisoire** : c'est la plus petite variante, et sa vitesse est du même ordre que celle de C0 et C1 hors W06. Le choix sera refait après correction du compactage C2, sur une machine non chargée.

## 6. Maintenance (W09)

| Opération | Durée | Pic RSS | Résultat |
|---|---|---|---|
| `verify` de B-1M | 90 s | 16 Mio | sain |
| `backup` | 870 s | 72 Mio | fait |
| `verify-backup` | 15 s | 14 Mio | sain |
| `restore` | 1 021 s | 73 Mio | fait |
| `verify` de la base restaurée | 82 s | 15 Mio | sain |

La sauvegarde et la restauration sont **lentes pour 2,2 Go**, avec environ 2,5 Mo/s. Elles sont dix fois plus lentes qu'une copie de fichiers sur ce disque. C'est à examiner.

## 7. Lecture concurrente (W10)

Trois lecteurs, chacun dans son processus, tirent au hasard des requêtes W02 à W07 pendant 300 s. On fait 3 essais sans écriture, puis 3 avec un import concurrent du mois d'août 2013 (325 525 parties) dans une copie de la base.

| | Requêtes en 300 s | p50 | p95 |
|---|---|---|---|
| Sans écriture | 20 · 35 · 53 | 5,7 · 2,4 · 2,5 s | 271 · 243 · 77 s |
| Avec import concurrent | 18 · 33 · 43 | 3,0 · 3,7 · 2,9 s | 320 · 276 · 82 s |

- Les lecteurs **continuent de répondre pendant un import**, sans erreur ni réponse incohérente. L'import s'achève et publie ses 325 525 parties. La base passe à 1 585 012 versions, et les totaux sont reconstruits automatiquement.
- Ces chiffres ne valent pas comme mesures de débit. Une seule requête o2 occupe un lecteur pendant plusieurs minutes quand trois processus se partagent trois processeurs déjà chargés. Le p95 mesure surtout o2.

## 8. Comparaison avec SQLite (B05)

Le témoin est SQLite 3.54.1 (`node:sqlite`), avec le schéma de `tools/bench/sqlite_witness.mjs` : une table des parties, une table des positions et des index B-tree. Il a été construit en **3 220 s**, dont 2 574 s de chargement et 376 s d'index, et occupe **4 447 Mo**, sans les sources. 21 requêtes sur 24 ont été traduites ; m4, o1, o3 et o4 ne l'ont pas été (§8 du protocole). Les médianes à chaud sont en secondes.

| Id | SQLite | GP-V | Rapport GP-V / SQLite | Réponses |
|---|---|---|---|---|
| d1 | 0,0005 | 0,18 | ×390 | égales |
| d2 | < 0,0001 | 0,19 | > ×1 000 | égales |
| d5 | 0,0004 | 0,26 | ×740 | égales (3 784) |
| p1 | 0,009 | 6,1 | ×650 | égales (112 766) |
| p2 | 0,0001 | 0,013 | ×200 | égales |
| p4 | < 0,0001 | 0,27 | > ×1 000 | égales |
| s1 | 5,0 | 3,6 | **×0,7** | **9 618 contre 9 624**, voir ci-dessous |
| s2 | 5,1 | 1,4 | **×0,3** | égales (1) |
| s3 | 4,6 | 0,24 | **×0,05** | égales (0) |
| s4 | 0,0002 | 0,27 | > ×1 000 | égales |
| m1 | 8,9 | 7,0 | **×0,8** | égales (89 547) |
| m2 | 0,014 | 1,5 | ×110 | égales (0) |
| o2 | 5,5 | 50 | ×9 | égales (765 109) |
| t1 | 0,010 | 0,001 | **×0,1** | égales |
| t2 | 2,8 | 0,006 | **×0,002** | égales (133 145) |
| t3 | 1,1 | 0,003 | **×0,003** | égales (34 464) |
| d4, t4 | 0,2 ; 0,5 | 8,1 ; 3,5 | — | **non comparables** : SQLite lit `UTCDate`, GP-V seulement `Date` (§1) |

**Écart sur s1 : GP-V a raison.** Les 6 parties en plus jouent `Nxf3` (une prise), puis Nc6 Bb5 a6. La requête « Nf3 » désigne le coup du cavalier en f3 : GP-V le reconnaît dans la position, prise comprise. SQLite compare du texte et ne le reconnaît pas.

**Taille.**

| | Disque |
|---|---|
| PGN d'origine `.pgn.zst` | 185 Mo |
| PGN décodé | 965 Mo |
| **GP-V B-1M (C2), sources comprises** | **2 155 Mo** |
| GP-V sans les sources | 1 970 Mo |
| SQLite (témoin) | 4 447 Mo |

## 9. Verdict (B07, FIN20)

Profil Desktop, critères du §9 du protocole :
- **Disque** : GP-V occupe **2 155 Mo contre 4 447 Mo pour SQLite, soit 52 % de moins**, sources comprises. Le seuil de 20 % est atteint.
- **p95 chaud par classe** (GP-V contre SQLite, en secondes) : W02 8,2 contre 0,28 ; W03 6,5 contre 0,08 ; W04 3,8 contre 5,5 ; W05 7,5 contre 9,3 ; W06 69 contre 6,5. GP-V est meilleur sur W04 et W05, mais bien plus lent sur W02, W03 et W06, souvent d'un facteur 100 à 1 000. La dégradation dépasse de loin les 10 % admis.

**Conclusion : aucun avantage revendicable face à SQLite.** Le gain de place ne compense pas le retard de vitesse. Conformément à B07, **la revendication d'avantage est suspendue et l'architecture des requêtes doit être réévaluée**. Le résultat est publié tel quel.

Ce que la campagne établit malgré tout :
- **Exactitude** : 1 259 487 parties identiques à chess.js, et réponses égales à SQLite partout où les requêtes ont le même sens. Sur s1, GP-V est plus juste que la comparaison textuelle.
- **Robustesse** : 5 imports aux comptes identiques, réimport sans effet, lecture pendant l'écriture, maintenance vérifiée.
- **Sobriété** : 1,8 Gio au plus, base deux fois plus petite que SQLite.
- **Points forts** : totaux instantanés (t1 à t3, 100 à 1 000 fois plus rapides que SQLite), recherches de suites de coups (s1 à s3), multicritère m1.

## 10. Constats à arbitrer

1. **Vérification systématique des candidats.** Même quand l'index est exact (position, joueur), GP-V relit et rejoue chaque partie candidate. C'est la cause principale du retard sur W02, W03 et W06. Il faudrait faire confiance aux index exacts et ne vérifier que ce que l'index ne décide pas.
2. **Relecture d'une partie (K09)** : 0,8 s au lieu de 5 ms. Il faut un accès direct à une partie, par exemple des trames zstd indépendantes par bloc de parties, ou une copie des enregistrements découpée.
3. **Compactage en C2 : base 5 à 7 fois plus lente.** À corriger avant tout usage de `compact`.
4. **Dates Lichess.** `UTCDate` n'est pas utilisée quand `Date` est absente. Toutes les dates de Lichess 2013 sont donc inconnues. Il faut décider si `UTCDate` (et `UTCTime`) doit servir de date de repli. C'est une règle de données, à inscrire dans la spécification.
5. **Sauvegarde et restauration à 2,5 Mo/s** : à profiler.
6. **Témoins restants** (protocole §8) : Scid, pgn-extract, CQLi, puis OCGDB et DuckDB à tenter. Ils restent à mesurer ; SQLite seul ne suffit pas à clore B05.
7. **Refaire les mesures de temps sur une machine non chargée**, avant toute publication hors du projet.

## 11. Suites données aux constats 1, 2 et 4 (2026-12-08)

L'utilisateur a validé les trois recommandations le 2026-12-08. Les mesures ci-dessous ont été prises le même jour, sur B-1M, avec une machine **très chargée** par d'autres applications (charge 9 à 21). La requête de référence d3 (joueur absent), que ces changements ne touchent pas, y prenait 1,4 s, contre 0,18 s pendant la campagne. Les temps ne valent donc que comparés entre eux, dans les mêmes conditions. Ils seront refaits sur une machine calme (constat 7).

**Constat 1 : index exacts (K01).** Le filtre peut ne contenir que des positions exactes (`position = fen …`, lues dans I01) et des conjoints que les faits précalculés décident (résultat, Elo, date, demi-coups). Les candidats ne sont alors plus relus ni rejoués : chacun est décidé sur ses faits (`ix_fact`). Les occurrences et les coups (`count occurrences`, `count moves`) prennent leurs demi-coups dans I01. En contrepartie, 32 de ces versions au plus sont rejouées en entier à chaque requête : elles doivent donner les mêmes lignes, sinon une erreur `integrity` arrête la requête. Ce contrôle est rapporté dans le certificat (`sample.confirmed`).

| Id | Compte | Avant, même charge | Après |
|---|---|---|---|
| p1, position fréquente | 112 766 (inchangé) | 44 s | 5 à 8 s |
| o2, coups après 1.e4 | 765 109 (inchangé) | 50 s mesurées pendant la campagne, sous une charge plus faible | 12 s |

Pour p1, le reste se répartit ainsi : environ 1 à 2 s pour lire I01, puis 2 à 4 s pour 112 766 lectures de faits. Aucun rejeu n'a lieu hors de l'échantillon. Les comptes de toutes les requêtes du banc sont identiques à ceux de la campagne. Un test compare ce chemin à l'interpréteur de référence (`crates/gpv-core/tests/vql.rs`).

**Constat 2 : relecture d'une partie (K09).** Chaque source compressée a désormais une copie à accès direct, `seek/<sha>`, découpée en morceaux de 128 Kio (`docs/FORMAT.md` §2). Sur 600 relectures (200 versions, 3 passes, graine 42) :

| | Avant | Après |
|---|---|---|
| p50 | 0,78 s | **0,002 s** |
| p95 | 2,0 s | 0,076 s |

La cible K09 (5 ms) est atteinte en médiane. Le coût en disque est de **+351 Mo** pour les 7 mois, soit 2,5 Go au total, encore 44 % de moins que SQLite. Ce coût vient de la bibliothèque Zstandard en Rust pur (`ruzstd`), qui ne compresse qu'au niveau le plus rapide. La construction prend 143 s pour B-1M (`gpv base seek`), et elle est faite automatiquement à l'import des nouvelles sources.

**Constat 4 : date de repli.** Quand `Date` est absente ou inconnue, la date d'une partie est lue dans `UTCDate`. La règle est fixée à la création de la base (`date_rule` du manifeste), parce que les index, les faits et les totaux sont construits selon elle. Les bases créées avant le 2026-12-08, dont B-1M, gardent la règle « `Date` seule » jusqu'à leur reconstruction. d4 et t4 restent donc à 0 sur B-1M, et ils seront mesurés sur une B-1M réimportée.

**Reste ouvert** :
- un coût fixe par requête : le certificat (échantillon de 32 versions écartées, comptage des inconnus) domine les requêtes sélectives comme d1 à d3 ;
- la lecture des faits un par un pour les grandes listes de candidats ;
- les constats 3, 5, 6 et 7.

## 12. Coût fixe du certificat et lecture des fiches (2026-12-09)

Suite aux deux points restés ouverts au §11. Mesures sur B-1M le 2026-12-09, machine moins chargée que la veille (charge 2 à 6). Les temps comprennent le lancement de `gpv query`.

**Joueurs (K12).** Pour `player = …`, le certificat relisait les 2 209 versions où un nom manque, afin de savoir si la réponse y était inconnue. Il les lit désormais dans I08, et n'évalue que celles qu'I03 a retenues comme candidates, où l'autre camp peut correspondre (VQL §3.6 bis).

| Id | Avant | Après |
|---|---|---|
| d1, joueur fréquent | 0,24 s | 0,06 à 0,15 s |
| d2, joueur rare | 0,22 s | 0,06 à 0,09 s |
| d3, joueur absent | 0,30 s | 0,05 à 0,09 s |
| d5, compte d'un joueur fréquent | 0,39 s | 0,15 à 0,29 s |

**Fiches et I01 (K13).** Les fiches `ix_fact` des candidates sont lues en une passe triée, chaque bloc une seule fois, les segments en parallèle (4 cœurs). Les jonctions trajectoire → versions d'I01 sont parallélisées de même.

| Id | Avant | Après |
|---|---|---|
| p1, position fréquente (112 766) | 0,92 à 1,17 s | 0,53 à 0,67 s |
| p3, après 1.e4 (765 108) | 1,74 à 1,84 s | 1,03 à 1,15 s |
| o2, coups après 1.e4 (765 109) | 12 s la veille, sous forte charge | 1,6 à 1,7 s |

Comptes et certificats identiques. Ce qui reste : pour p1, environ 0,17 s pour lire I01 et 0,25 s pour décompresser les blocs de fiches. Ces blocs sont compressés par `ruzstd` en Rust pur, à environ 50 Mo/s, et une liste de 100 000 candidates touche presque tous les blocs. SQLite répond à p1 en 0,01 s sur son index. Pour s'en approcher, il faudrait un compteur par position dans I01, ou un cache des fiches décompressées dans le serveur. Ce sera une décision séparée.

## 13. Nouvelle mesure complète et verdict révisé (2026-12-09)

**Base.** B-1M a été réimportée sous la règle de date 1 (`UTCDate` en repli, §11) dans une nouvelle base, `/data/bench/1m-r1`. L'ancienne a été conservée, puis supprimée le 10 décembre pour libérer de la place sur le VPS ; elle se reconstruit par réimport (environ 11 min). L'import a pris 635 s ; on retrouve 1 259 487 versions et 2,4 Go, copies d'accès direct comprises. Commit `adfa7c9`.

**Conditions.** La machine n'était pas calme : charge de 3,2 à 8,3, médiane 5,7, due à d'autres applications. Pendant la campagne, elle était plus basse. Les gains ci-dessous sont donc des minorants, et les écarts de quelques dizaines de pour cent sur les requêtes inchangées (s1, s2, p4) relèvent de la charge. Une mesure sur machine calme reste à faire avant toute publication hors du projet.

**Comptes.** Ils sont identiques à ceux de la campagne pour toutes les requêtes, sauf les dates :
- t4 compte maintenant **77 113**, comme SQLite (0 auparavant) ;
- d4 rend une page de 20 parties (0 auparavant).

Ces deux requêtes deviennent comparables à SQLite.

**Médianes à chaud, en secondes (campagne → aujourd'hui) :**

| Id | Campagne | Aujourd'hui | SQLite |
|---|---|---|---|
| d1 / d2 / d3 | 0,18 / 0,19 / 0,18 | 0,044 / 0,045 / 0,036 | < 0,001 |
| d4 | 8,1 (0 ligne) | 4,3 | 0,20 |
| d5 | 0,27 | 0,15 | 0,0004 |
| p1 | 6,1 | 0,58 | 0,009 |
| p2 | 0,013 | 0,045 | 0,0001 |
| o2 | 50 | 1,7 | 5,5 |
| o3 / o4 | 0,59 / 1,06 | 0,31 / 0,38 | non traduites |
| t4 | 3,5 (0) | 0,40 (77 113) | 0,49 |
| s1 / s2 / s3 | 3,6 / 1,4 / 0,24 | 4,1 / 1,9 / 0,30 | 5,0 / 5,1 / 4,6 |
| m1 / m2 | 7,0 / 1,5 | 6,9 / 1,3 | 8,9 / 0,014 |

**Relecture d'une partie (W08, 600 lectures).** p50 de 0,0016 s et p95 de 0,0033 s, contre 0,83 et 1,98 s pendant la campagne. La cible K09 de 5 ms est tenue jusqu'au p95.

**p95 chaud par classe, en secondes (GP-V aujourd'hui, campagne, SQLite) :**

| Classe | Aujourd'hui | Campagne | SQLite | GP-V face à SQLite |
|---|---|---|---|---|
| W02 documentaire | 4,4 | 8,2 | 0,28 | ×16, plus lent |
| W03 position | 0,76 | 6,5 | 0,08 | ×10, plus lent |
| W04 séquences | 4,3 | 3,8 | 5,5 | **22 % plus rapide** |
| W05 multicritère | 7,3 | 7,3 | 9,3 | **22 % plus rapide** |
| W06 ouvertures | 3,6 | 59 | 6,5 (o2 seule) | **44 % plus rapide** |

**Verdict révisé (B07, FIN20).** Avec 2,4 Go contre 4,4 Go, le disque reste 46 % plus petit que celui de SQLite. Sur trois classes, W04, W05 et W06, GP-V est au moins 20 % plus rapide au p95 sans rien perdre en disque : selon le §9 du protocole, **l'avantage est revendicable sur ces trois classes**, sous réserve de la mesure sur machine calme. Pour W06, SQLite n'a qu'une requête traduite. Sur W02 et W03, GP-V reste 10 à 16 fois plus lent. Le verdict du §9 de ce document est donc remplacé par un avantage partiel : base deux fois plus petite, plus rapide pour les séquences, le multicritère et les ouvertures, plus lente pour les recherches documentaires et de position.

**Points restants :**
- d4 (`event ~` et date) domine W02 ;
- p2 (position rare) est passé de 13 à 45 ms, à cause du coût fixe du contrôle par échantillon des index exacts ;
- les constats 3, 5 et 6 du §10.

## 14. Constats 3, 5 et 6 traités, et nouveaux témoins (2026-12-09)

**Conditions.** Charge de 1,4 à 3,1 pendant ces mesures, plus basse qu'au §13 (3,2 à 8,3) mais pas nulle : la machine n'est pas réservée. Toutes les mesures sont à chaud, 5 répétitions pour GP-V et DuckDB, 3 pour les outils qui parcourent le PGN. Résultats bruts : `work/s4/bench/results/` (`cmpb-*`, `duckdb-*`, `pgnextract-*`, `cqli-*`).

**Constat 3 : compaction (K19).** La compaction complète de B-1M prend maintenant 124 s, contre 887 s pendant la campagne. Avant cette correction, elle produisait un seul segment : les requêtes de position (p1, p4, s4, o2) devenaient 1,5 à 1,9 fois plus lentes, parce que les lectures segment par segment en parallèle (K13) n'avaient plus qu'un fil. Elle produit désormais un segment par cœur, d'au moins 64 Mio (`docs/FORMAT.md` §5.1). Sur les 25 requêtes, la base compactée (3 segments) est en moyenne géométrique 0,91 fois le temps de la base importée, au pire 1,08 fois. Les réponses sont identiques. **Le défaut du §5 est corrigé** ; le choix de codec (FIN20) peut être refait.

**Constat 5 : sauvegarde et restauration.** Sur la même base (2,2 Go) :

| Opération | Campagne | Aujourd'hui | Cause |
|---|---|---|---|
| `backup` | 870 s | **38 s** (57 Mo/s) | le contrôle des réponses relit 1 000 parties ; chaque relecture prenait 0,8 s avant K09, 1,6 ms depuis |
| `verify-backup` | 15 s | 4,6 s | |
| `restore` | 1 021 s | **94 s**, vérification complète comprise | la base restaurée n'avait pas de copies d'accès direct : elles sont maintenant reconstruites à la restauration (K19), puis la base est vérifiée |
| copie brute des fichiers | — | 3,3 s | |

La restauration est dominée par la vérification complète de la base restaurée (environ 80 s), qui est voulue.

**Constat 6 : témoins restants.** Mêmes requêtes, quand le langage du témoin les exprime avec le même sens (protocole §8). p95 chaud par classe, sur les seules requêtes traduites, GP-V mesuré sur les mêmes :

| Témoin | Disque | Construction | W02 | W03 | W04 | W05 | W06 | W07 |
|---|---|---|---|---|---|---|---|---|
| **DuckDB 2.0.1** (schéma du témoin SQLite) | **894 Mo** | 20 s depuis SQLite | 0,005 contre 0,16 | 0,008 contre 0,36 | 0,23 contre 4,0 | 0,066 contre 4,9 | 0,069 contre 1,0 | 0,004 contre 0,42 |
| pgn-extract 19.04 (parcours) | 965 Mo de PGN | aucune | 21 contre 0,16 | 77 contre 0,36 | 69 contre 0,15 (s4) | 38 contre 5,1 (m1) | — | 104 contre 0,004 |
| CQLi 1.0.8 (parcours, 3 fils) | 965 Mo de PGN | aucune | 30 contre 0,05 | 37 contre 0,36 | 37 contre 4,0 | 27 contre 2,3 (m4) | — | 30 contre 0,004 |
| Scid 5.2 (si5) | 392 Mo | 28 s | joueur : 0,04 contre 0,05 | non mesuré | — | — | — | — |
| Scid 4.7 (si4) | — | — | **non reproduit** : la base s'arrête à 524 287 parties (2¹⁹ − 1), limite du format | | | | | |
| OCGDB | — | — | **non reproduit** : la construction de son code source téléchargé n'a pas été autorisée dans cette session | | | | | |

(Secondes : témoin contre GP-V. GP-V : 2,4 Go, sources et copies d'accès direct comprises ; 2,0 Go de segments.)

**Réponses.** Les comptes sont égaux à ceux de GP-V partout, sauf :
- pgn-extract, p1 et p4 : 112 796 contre 112 766. pgn-extract ne compare probablement pas les droits de roque ni la prise en passant ; CQLi, qui compare l'échiquier et le trait, trouve 112 766 ;
- CQLi, s1 : 9 639 contre 9 624 ; **écart non expliqué**, à analyser ;
- DuckDB, s1 : 9 618, comme SQLite (la comparaison de texte ne reconnaît pas `Nxf3` ; §8) ; d4 n'est pas comparable, car `LIKE` y respecte la casse.

**Ce que cela change au verdict (§13, protocole §9).**
- Face aux outils qui parcourent le PGN (pgn-extract, CQLi), GP-V est de 7 à plus de 10 000 fois plus rapide sur toutes les classes. Ce n'est pas une revendication au sens du §9, qui compare des SGBD à disque comparable ; ces outils n'ont pas de base.
- Face à Scid 5.2, la recherche par joueur est de même ordre ; Scid occupe 6 fois moins de place, mais il ne stocke ni positions indexées ni enregistrements exacts. La comparaison reste partielle tant que sa recherche par position n'est pas mesurée.
- **Face à DuckDB, GP-V perd sur les deux indicateurs principaux** : 2,7 fois plus de disque, et 15 à 100 fois plus lent au p95 sur chaque classe, à réponses égales. L'avantage partiel du §13 face à SQLite (W04, W05, W06) **ne tient pas face à DuckDB**. Selon B07, ce résultat est publié tel quel : un SGBD généraliste en colonnes, avec un schéma plat de positions hachées, fait mieux que GP-V sur cette charge. GP-V garde ce que ce schéma n'offre pas : enregistrements exacts relus, réponses certifiées (un zéro dit s'il est certain), positions exactes et non hachées, motifs, matériel, variantes, explorateur, curation. La question de l'architecture des requêtes (§9) est donc rouverte, face à DuckDB.

**Reste à faire.** La mesure sur machine calme (constat 7). L'écart CQLi sur s1. La recherche par position de Scid 5.2. OCGDB, si sa construction est autorisée.

## 15. Fusion avec les techniques de DuckDB, étape 1 : tables en colonnes (K20, 2026-12-09)

**Décision de l'utilisateur (2026-12-09).** GP-V reste son propre moteur, conçu pour les échecs, sans dépendre de DuckDB. Il reprend ses techniques, dans cet ordre :
1. table des parties en colonnes ;
2. colonne des coups compacte ;
3. positions associées directement aux parties ;
4. parallélisme plus fin.

**Fait.** Les fiches, les noms de joueurs et les étiquettes indexées sont rangés par colonnes, par blocs de 4 096 parties, avec les bornes de chaque bloc (`docs/FORMAT.md` §5.7). Un bloc que ses bornes excluent n'est pas lu. Un nom ou une étiquette est comparé une fois par valeur distincte du bloc, et les blocs sont répartis sur les cœurs. Construction sur B-1M par `gpv base reindex` : 33 s, 42 Mo (2 % de la base).

**Banc (25 requêtes, 5 répétitions à chaud, charge 3,2 à 5,2).** Réponses identiques sur les 25 requêtes. Moyenne géométrique : 0,84 fois le temps du §14.

| Requête | Avant (§14) | K20 | DuckDB |
|---|---|---|---|
| d4 (tournoi `~ "blitz"`, date, page) | 1,04 s | **0,16 s** | — (non comparable) |
| d5 (compte d'un joueur) | 0,16 s | **0,10 s** | 0,0026 s (d1) |
| m3 (joueur rare, Elo ≥ 2900) | 0,30 s | **0,09 s** | — |
| t4 (date certaine, Elo noir) | 0,41 s | **0,06 s** | 0,0014 s |
| autres | inchangé (à ±20 %, bruit de charge) | | |

Mesures hors banc (ligne de commande, processus neuf à chaque requête) :
- `count games where event ~ "blitz" and elo.white >= 2000` : 2,7 s → 0,21 s ;
- `count games where event = "Rated Blitz game"` : 0,4 s → 0,15 s ;
- `games where event ~ "bullet" and elo.white >= 2200 limit 20` : 0,9 s → 0,24 s.

**Garantie.** Un compte décidé sur les colonnes rejoue 32 versions tirées au hasard sur leur enregistrement ; un écart fait échouer la requête. Une page vérifie toutes les versions qu'elle rend. Le tirage des exclues contrôle qu'aucune n'est vraie ni inconnue sur son enregistrement. La purge réécrit les blocs ; le test de purge décode chaque bloc et vérifie qu'aucun texte purgé n'y reste.

**Écart restant avec DuckDB.**
- Sur les petites requêtes, le temps de GP-V est surtout le coût du certificat. Il relit environ 32 parties tirées au hasard, une à une, à environ 1,5 ms chacune pour un classement (trajectoire et observation comprises). Sur t4, cela fait 50 de ses 60 ms. C'est le prix du zéro certain. Sa parallélisation relève de l'étape 4.
- Les suites de coups (s1 à s3, m1, m2) relèvent de l'étape 2, les positions (p1, p4, o1) de l'étape 3.

## 16. Étape 2 : colonne des coups compacte (K21, 2026-12-09)

**Fait.** Les coups de la ligne principale sont rangés dans les blocs en colonnes (`ix_cmoves`, `docs/FORMAT.md` §5.7). Chaque bloc porte un dictionnaire des coups qui y sont joués, et chaque partie y est une suite de codes de 16 bits. Avec chaque coup sont stockées les cases de ses **rivales** : les autres coups de la même pièce vers la même case. Cela suffit pour reconnaître un coup écrit (`Nf3`, `Ng1f3`, `g1f3`, `0-0`…) exactement comme sur l'échiquier, sans rejouer la partie. Un test le vérifie sur plus d'un million de couples position et écriture. `move`, `contains moves` et `line` sont ainsi décidés sur les colonnes. Une écriture est comparée une fois par coup distinct du bloc, puis la séquence est cherchée dans les codes.

Construction sur B-1M par `gpv base reindex` : 96 à 112 s. La table occupe 160 Mo, soit environ 1,6 octet par demi-coup. Elle est stockée sans Zstandard : la décompression (`ruzstd`) coûtait la moitié du temps d'une recherche (0,8 s de calcul sur 1,6 s), pour un gain de place quasi nul. Un premier format, à codes de longueur variable, coûtait encore 0,74 s de décodage ; les codes de largeur fixe l'ont supprimé.

**Correction de la compaction.** Quand deux segments portaient le même bloc en colonnes, la compaction gardait le plus ancien. Elle garde désormais le plus récent, celui qu'une réindexation vient de reconstruire.

**Banc (25 requêtes, 5 répétitions à chaud, charge 6,0 à 7,4, plus élevée qu'au §15).** Les réponses sont identiques sur les 25 requêtes. Moyenne géométrique : 0,72 fois le temps du §15.

| Requête | §15 (K20) | K21 | Gain |
|---|---|---|---|
| s1 `contains moves "Nf3 Nc6 Bb5 a6"` | 4,01 s | **0,27 s** | × 15 |
| s2 séquence rare | 1,32 s | **0,27 s** | × 4,9 |
| m1 Elo, résultat et `line "e4 e5"` | 4,64 s | **0,23 s** | × 21 |
| m2 joueur fréquent, séquence et date | 1,07 s | **0,08 s** | × 13 |
| s3 séquence absente | 0,26 s | 0,29 s | inchangé (déjà décidée par l'index I07) |
| s4 page `line "e4 c5 Nf3 d6"` | 0,16 s | 0,18 s | inchangé |

Les autres requêtes ne lisent pas les coups. Quatre d'entre elles (d4, d5, p1, p4) mesurent 0,6 à 0,7 fois leur vitesse du §15, et trois (d1 à d3) l'inverse : c'est attribué à la charge de la machine (7 contre 3 à 5), sans vérification sur machine calme (constat 7, toujours ouvert).

**Ce qui reste lent :**
- les positions et le matériel (m4 2,6 s, o1 4,0 s, p1 0,5 s), qui relèvent de l'étape 3 ;
- le tirage de vérification (32 parties relues une à une), qui relève de l'étape 4 et de l'option de vérification validée par l'utilisateur.

## 17. Vérification réglable (K22, 2026-12-09)

**Décision de l'utilisateur (2026-12-09).** Le contrôle des réponses devient une option ; le décompte des inconnues reste toujours fait.

**Fait.** Trois niveaux, `verify none|sample|full`, réglables dans la requête VQL ou en option de chaque connecteur (ligne de commande, HTTP, ABI C, Python, TypeScript). Chaque certificat dit le niveau appliqué (`verification`). `full` est l'ancien `certify` (requête refaite sans index). `none` ne rejoue aucune version.

**Mesure.** B-1M, module Python ouvert une fois, médiane de 6 exécutions, charge 5,3 à 5,6 :

| Requête | `sample` (défaut) | `none` | Écart |
|---|---|---|---|
| t4 (date certaine, Elo noir) | 73 ms | 40 ms | 33 ms |
| o3 | 283 ms | 229 ms | 54 ms |
| s1 (`contains moves "Nf3 Nc6 Bb5 a6"`) | 275 ms | 241 ms | 34 ms |
| d4 (page `event ~ "blitz"`, date) | 258 ms | 219 ms | 39 ms |
| d5 (compte d'un joueur) | 105 ms | 91 ms | 14 ms |
| m2 | 78 ms | 72 ms | 5 ms |

Les réponses et les inconnues sont identiques dans les deux modes.

**Lecture honnête.** Le gain de `none` va de 5 à 55 ms. Il compte surtout sur les petites requêtes : t4 va 1,8 fois plus vite. Je l'avais estimé à 5 fois ; c'était trop optimiste, car le tirage coûtait 33 ms et non 50 ms sur cette requête. La relecture parallèle du tirage (étape 4) devrait rapprocher le mode par défaut de `none` sans rien retirer à la garantie.

## 18. Étape 3 : positions associées aux parties (K23, 2026-12-09)

**Fait.**
- **Classement et matériels par partie.** Les tables en colonnes portent désormais, pour chaque partie, son classement d'ouverture et les matériels qu'atteint sa ligne principale (`ix_cpos`, `docs/FORMAT.md` §5.7). Ils sont calculés une fois, à l'import ou par `reindex`, avec la bibliothèque d'ouvertures compilée, que la couverture nomme. `classification …` et `reaches material …` sont décidés sur les colonnes, sans relire ni rejouer les parties.
- **D'une position aux parties, sans copie.** La jointure entre trajectoires et versions lit les clés des blocs sans les copier, et ses blocs sont lus en parallèle.
- **Fiches lues par blocs.** Les fiches des versions retenues par l'index des positions sont lues dans les colonnes, par blocs décodés en parallèle, au lieu d'une recherche par version.
- **Une seule recherche par position.** Sur une base ouverte en lecture, les occurrences d'une position ne sont cherchées qu'une fois par requête.
- **Choix du chemin pour une page.** Quand le filtre impose de rejouer chaque candidate (coups, positions), une page ne garde le chemin des index qu'en dessous d'environ 2 000 candidates.

Construction sur B-1M par `gpv base reindex` : 128 s, charge 9 à 13.

**Banc (25 requêtes, 5 répétitions à chaud, charge 4,0 à 5,1).** Réponses identiques sur les 25 requêtes. Moyenne géométrique : 0,49 fois le temps du §16 (K21).

| Requête | §16 (K21) | K23 | Gain |
|---|---|---|---|
| o1 `classification eco = "C60"` | 4,04 s | **0,14 s** | × 30 |
| m4 Elo ≥ 2000 et `reaches material "KRPkr"`, page | 2,64 s | **0,16 s** | × 17 |
| o2 `count moves where position = fen …` (765 109) | 1,30 s | **0,34 s** | × 3,8 |
| p1 compte d'une position fréquente (112 766) | 0,52 s | **0,15 s** | × 3,6 |
| p4 page de cette position | 0,23 s | **0,05 s** | × 4,9 |
| o4 coups suivants, page | 0,46 s | **0,10 s** | × 4,8 |
| o3 `classification ~ "Najdorf…"` | 0,30 s | **0,13 s** | × 2,3 |
| s4 page `line "e4 c5 Nf3 d6"` | 0,18 s | **0,03 s** | × 5,9 |

d2 et d3 paraissent 0,5 à 0,7 fois plus lentes ; leurs temps (20 à 40 ms) sont dans le bruit de la machine.

**Ce qui reste.**
- Étape 4, parallélisme plus fin : le tirage de vérification, relu partie par partie, coûte encore 30 à 50 ms par requête.
- La recherche d'un nom de site (`site ~`, 1,26 million de valeurs distinctes) prend environ 0,66 s ; elle n'est pas dans le banc.
- Mesure sur machine calme (constat 7).

## 19. Étape 4 : parallélisme plus fin (K24, 2026-12-09) et mesure sur machine calme

**Fait.**
- **Tirage relu en parallèle.** Les trois tirages de vérification relisent leurs versions en parallèle sur les cœurs. Ce sont les 32 versions décidées sur les colonnes, les 32 décidées par les index exacts, et les versions écartées par les index. Les versions tirées et l'ordre des contrôles sont les mêmes qu'en séquence : une graine (`--seed`) rejoue toujours le même tirage.
- **Estimation des index sautée quand elle ne change rien.** C'est le cas d'un compte dont les fiches seules ne décident pas le filtre, et d'une page avec un prédicat tolérant (`~`) : tous deux prennent les colonnes quoi qu'il arrive. Pour `event ~ …`, cette estimation coûtait un passage sur l'index des étiquettes (169 ms sur d4).

**Banc (25 requêtes, 5 répétitions à chaud).** La charge était de 2,4 à 3,0 : c'est la première mesure complète sur machine calme (constat 7). Réponses identiques sur les 25 requêtes.
- Moyenne géométrique : 0,72 fois le temps du §18 (K23), et 0,26 fois celui du §15 (K20, avant l'étape 2).
- Les ralentissements attribués à la charge aux §16 et §18 ne se retrouvent pas, toutes sous le temps de K20 :
  - d5 : 0,081 s contre 0,095 s ;
  - p1 : 0,085 s contre 0,369 s ;
  - p4 : 0,023 s contre 0,146 s ;
  - d4 : 0,038 s contre 0,157 s.

  Le constat 7 est levé.

| Requête | §15 (K20) | §18 (K23) | K24 |
|---|---|---|---|
| d4 page `event ~ "blitz"`, date | 0,157 s | 0,198 s | **0,038 s** |
| t4 date certaine, Elo noir | 0,062 s | 0,090 s | **0,043 s** |
| p1 compte d'une position fréquente | 0,369 s | 0,145 s | **0,085 s** |
| o1 `classification eco = "C60"` | 3,93 s | 0,135 s | **0,083 s** |
| m1 Elo, résultat, `line "e4 e5"` | 4,64 s | 0,171 s | **0,127 s** |
| s1 `contains moves "Nf3 Nc6 Bb5 a6"` | 4,01 s | 0,205 s | **0,154 s** |
| o2 `count moves where position = fen …` | 1,37 s | 0,343 s | **0,276 s** |

**Coût de la vérification par défaut.** Module Python ouvert une fois, B-1M, charge 2,3 :
- l'écart entre `sample` (défaut) et `none` est de 8 à 13 ms par requête (12 à 55 ms au §17) ;
- t4 : 39 ms en `sample`, 27 ms en `none`.

**Ce qui reste.**
- La plus lente du banc est o2 (0,28 s) : elle compte 765 109 coups depuis une position.
- `site ~` prend environ 0,66 s (hors banc).
- Une requête en ligne de commande paie en plus 30 à 40 ms d'ouverture de la base.

## 20. Nouvelle comparaison avec DuckDB, après le plan en quatre étapes (2026-12-10)

**Conditions.**
- **Machine calme :** charge de 0,4 au départ, 2,2 à la fin.
- **Même base :** B-1M, 1 259 487 parties.
- **Mêmes requêtes :** les 21 requêtes du banc que le témoin SQL du §14 exprime (protocole §8). DuckDB 2.0.1 garde le schéma du §14, avec positions hachées.
- **Même mesure :** les deux moteurs tournent dans un processus Python déjà ouvert, à chaud. Deux tours alternés DuckDB puis GP-V, 5 répétitions par tour ; on retient la médiane des 10 mesures.
- **Vérification de GP-V :** mode par défaut (`sample`), puis en `none` dans une seconde mesure.
- **Résultats bruts :** `work/s4/bench/results/duckdb24-*.jsonl` et `cmpdk24-*.jsonl` ; script `work/s4/bench/dk24.sh`.

**Réponses.** Les comptes sont égaux sur toutes les requêtes comparables, avec deux exceptions déjà connues au §14 :
- s1 : DuckDB trouve 9 618 et GP-V 9 624, parce que la comparaison de texte ne reconnaît pas `Nxf3` ;
- d4 : non comparable, car `LIKE` respecte la casse (DuckDB trouve 0 partie).

**Médianes.** Temps en millisecondes ; un rapport au-dessus de 1 veut dire que GP-V est plus lent.

| Requête | GP-V défaut | GP-V `none` | DuckDB | Rapport (défaut) |
|---|---|---|---|---|
| d1 page joueur fréquent | 15,3 | 6,3 | 2,0 | 7,5 |
| d2 page joueur rare | 13,5 | 6,7 | 3,8 | 3,5 |
| d3 joueur absent | 15,6 | 5,1 | 3,8 | 4,1 |
| d5 compte joueur fréquent | 66,0 | 63,9 | 3,5 | 19 |
| p1 compte position fréquente | 73,7 | 58,8 | 5,2 | 14 |
| p2 position rare | 16,0 | 5,3 | 1,4 | 11 |
| p3 position absente | 9,3 | 1,0 | 1,0 | 9,3 |
| p4 page position | 16,7 | 7,8 | 6,7 | 2,5 |
| **s1** `contains moves` fréquent | **142** | 129 | 237 | **0,6** |
| **s2** séquence rare | **143** | 128 | 224 | **0,6** |
| **s3** séquence absente | **140** | 125 | 232 | **0,6** |
| **s4** page `line` | **12,8** | 4,3 | 19,8 | **0,6** |
| m1 Elo, résultat, `line "e4 e5"` | 134 | 93 | 59 | 2,3 |
| **m2** joueur, séquence, date | **44** | 33 | 62 | **0,7** |
| m3 joueur rare, Elo ≥ 2900 | 64 | 54 | 0,8 | 81 |
| o2 coups joués depuis une position | 316 | 235 | 53 | 6,0 |
| t1, t2 comptes simples | 0,7 ; 2,9 | 0,6 ; 2,8 | 0,4 ; 2,4 | 1,7 ; 1,2 |
| **t3** compte simple | **0,7** | 0,7 | 1,9 | **0,4** |
| t4 date certaine, Elo noir | 33 | 26 | 1,9 | 18 |

**En résumé.**
- **Écart global.** En moyenne géométrique, GP-V est 3,5 fois plus lent que DuckDB avec la vérification par défaut, et 2,2 fois plus lent en `none`. Au §14, l'écart était de 15 à 100 fois au p95 par classe.
- **Où GP-V gagne.** Sur les suites de coups (s1 à s4) et la requête mixte m2, GP-V est maintenant 1,4 à 1,8 fois plus rapide que DuckDB. Il reste exact : il trouve `Nxf3`, que le texte de DuckDB rate.
- **Où GP-V perd encore nettement.** La recherche par joueur (d5, m3), la date certaine (t4) et les positions (p1, p2, o2) restent de 6 à 80 fois plus lentes. Le contrôle par tirage n'en est plus la cause principale : en `none`, d5 prend encore 64 ms et m3 54 ms.
  - Ce temps se passe dans le parcours des colonnes avant toute vérification, mesuré au §19 (d5 : 91 ms sur 100 ms).
  - DuckDB lit une seule colonne compressée par segments, avec ses bornes. GP-V lit le bloc de noms de chaque groupe de 4 096 parties, et compare ces noms une fois par bloc.
- **Disque.** GP-V occupe 2,9 Go et DuckDB 894 Mo, soit 3,2 fois plus. Les 2,9 Go se répartissent ainsi : segments en service 2,31 Go, copies d'accès direct 0,37 Go, sources 0,19 Go.
  - *Correction du 2026-12-10.* Une première version de cette section donnait 3,4 Go et 3,8 fois. Ce chiffre comptait 0,53 Go d'anciens segments que la base n'utilise plus : ce sont des restes de la réindexation forcée, libérables par `gpv base collect`.
  - Par table (`gpv base stat`, champ `table_bytes`) :
    - index des positions : 1 082 Mo (47 %) ;
    - index des coups I02 (`ix_move`) : 332 Mo ;
    - colonne des coups (`ix_cmoves`) : 183 Mo ;
    - trajectoires : 169 Mo ;
    - versions : 123 Mo ;
    - signatures I07 : 89 Mo ;
    - positions par partie (`ix_cpos`) : 82 Mo ;
    - tout le reste : moins de 40 Mo par table.

**Ce que GP-V donne et que DuckDB ne donne pas, sur ces mêmes requêtes.**
- Des positions exactes : pas de hachage, et le roque et la prise en passant sont comparés.
- Des coups reconnus sur l'échiquier, et non comme du texte.
- Un certificat avec chaque réponse : nombre d'inconnues, zéro certain ou non, tirage rejoué.
- Les enregistrements exacts relus.
- Des requêtes que le schéma SQL n'exprime pas : matériel, classification, explorateur (m4, o1, o3, o4).

**Pistes pour l'écart qui reste.** Elles sont mesurables, mais aucune n'est faite :
1. Un dictionnaire de noms global, avec bornes par bloc, pour d5, m3 et d1 à d3.
2. Une colonne de dates et d'Elo lue sans décoder la fiche entière, pour t4 et m3.
3. Un compte de positions décidé sur l'index des positions sans joindre les versions, pour p1 et o2.
4. La place sur disque : compresser les colonnes de coups et de positions autrement qu'avec Zstandard, qui avait été retiré pour sa lenteur au §16.

## 21. Pistes du §20, première étape (K25, 2026-12-10)

**Décisions de l'utilisateur (2026-12-10).**
- (a) Exactitude et certitude d'abord. La vitesse doit rester du même ordre que DuckDB : au plus environ 3 fois son temps, et les requêtes interactives sous 20 ms environ.
- (c) Export Parquet et Arrow d'abord ; une extension DuckDB native viendra plus tard, si elle est demandée.
- La place sur disque est importante : 2 Go au plus sur B-1M, sans perdre la vitesse gagnée.

**Diagnostic.** Mesuré dans le parcours des colonnes, sur le compte d'un joueur fréquent (d5). La machine n'a que 3 cœurs : c'est donc le travail par bloc qui compte.
- Lecture et décompression Zstandard des blocs : environ 55 % du calcul.
- Décodage des noms : environ 25 %, avec un `varint` par nom, par liste et par code.
- Décodage des fiches : environ 15 %.
- S'y ajoutent 14 ms par requête pour relire la liste des 310 blocs.

**Fait.**
- La liste des blocs reste en mémoire tant qu'une base ouverte en lecture le reste.
- Toutes les tables en colonnes sont écrites sans Zstandard.
- Les fiches, les noms et les étiquettes en colonnes ont une disposition à largeur fixe (`docs/FORMAT.md` §5.7). L'ancienne disposition reste lue, et un test le vérifie.
- `gpv base stat` donne la place de chaque table (`table_bytes`).
- Les colonnes passent de 373 Mo à 389 Mo.

**Mesure provisoire.** La machine était chargée (charge 10 à 11, venant d'autres processus du serveur). Les temps sont donc des minimums sur 15 exécutions, en `none`, dans un processus ouvert. Ils ne se comparent pas directement aux médianes du §20.

| Requête | §20 (médiane, machine calme) | K25 (minimum, machine chargée) |
|---|---|---|
| d5 compte joueur fréquent | 64 ms | 32 ms |
| m3 joueur rare, Elo ≥ 2900 | 54 ms | 27 ms |
| t4 date certaine, Elo noir | 26 ms | 21 ms |
| d4 `event ~ "blitz"`, date | 26 ms | 10 ms |

Le banc complet, face à DuckDB et sur machine calme, sera refait à la fin des quatre pistes.

**Correction au §20.** La base occupait 2,9 Go et non 3,4 Go : 0,53 Go d'anciens segments n'étaient plus utilisés. `gpv base collect` les a libérés.

**Signature des noms par bloc (K26, 2026-12-10).** Chaque bloc porte un résumé de ses noms (`docs/FORMAT.md` §5.7). Un bloc où le joueur cherché ne peut pas être n'est pas lu. Cela ne change ni l'exactitude ni le compte des inconnues : un refus est certain, et une acceptation fait lire le bloc. Coût : 0,6 Mo. Mesure en minimum sur 15 exécutions, dans un processus ouvert, avec une charge de 3,5 (plus basse que pour la mesure précédente, qui était à 10 ou 11) :

| Requête | K25 (`none`) | K26 (`none`) | K26 (`sample`) |
|---|---|---|---|
| d5 compte joueur fréquent | 32 ms | 17 ms | 21 ms |
| m3 joueur rare, Elo ≥ 2900 | 27 ms | 13 ms | 16 ms |
| m2 joueur, séquence, date | — | 22 ms | 28 ms |
| d1 à d3 pages joueur | 4 à 5 ms | 5 à 6 ms | 6 à 9 ms |

Une partie de l'écart entre K25 et K26 vient de la charge plus basse ; le banc sur machine calme fera la part.

**Positions : lien trajectoire → partie en mémoire, et compte sans listes (K27, 2026-12-10).**

*Diagnostic.* Mesures provisoires, retirées ensuite. Sur p1, presque tout le temps passait du lien entre trajectoires et parties à la partie elle-même : 69 à 75 ms pour 112 766 parties. L'index des positions pointe vers les trajectoires, et chaque trajectoire était cherchée une à une dans une table compressée. Sur o2, la décision partie par partie construisait en plus une liste de lignes pour chacune des 765 109 parties, alors qu'un compte n'en demande que le nombre.

*Fait.*
- Sur une base ouverte en lecture, toutes les paires (trajectoire, version) sont chargées en mémoire au premier besoin : environ 16 octets par version, 20 Mo sur B-1M. Ce chargement coûte environ 240 ms à la première requête de position, une seule fois.
- Un compte décidé par les index exacts compte les occurrences sans construire de lignes, en un seul passage, puisque parties et occurrences sont triées dans le même ordre.
- Les réponses sont inchangées : test de comparaison avec l'interpréteur de référence, et mêmes comptes sur le banc.

*Mesure.* Minimum sur 15 exécutions, processus ouvert, charge de 3,0 à 3,6 :

| Requête | §20 (`none`) | K27 (`none`) | K27 (`sample`) |
|---|---|---|---|
| p1 compte d'une position fréquente | 59 ms | 22,5 ms | 43 ms |
| o2 coups joués depuis une position | 235 ms | 168 ms | 184 ms |
| p4 page d'une position | 8 ms | 7,6 ms | 17 ms |

*Reste.*
- p1 avec le contrôle par défaut (43 ms) : vérifier une partie par la position oblige à rejouer ses coups.
- o2 : la lecture des fiches (environ 58 ms) et le tri des 765 000 occurrences.

**Place sur disque : compression officielle Zstandard à l'écriture (K28, 2026-12-10).**

*Constats.*
- **L'index des coups I02 (`ix_move`, 332 Mo) reste utile.** Mesure provisoire en désactivant son usage : les réponses sont identiques, mais les recherches de coups sont 1,5 à 2,2 fois plus lentes (s1 : 116 ms au lieu de 235 ms ; page `move "Qxf7#"` : 84 ms au lieu de 185 ms). Il est gardé.
- **Toute la compression de GP-V était faite au niveau le plus faible.** C'est le seul que `ruzstd` implémente ; ses autres niveaux sont marqués non implémentés.

*Décision de l'utilisateur (2026-12-10).* Ajouter la bibliothèque officielle Zstandard, écrite en C, pour l'écriture seulement. La lecture reste en Rust pur, et le format ne change pas.

*Fait.*
- Les segments sont écrits au niveau 3. Le niveau 9 a été mesuré : 4 % de place en moins, mais une compaction 80 % plus lente (152 s au lieu de 85 s). Il n'a pas été retenu.
- Les copies d'accès direct sont écrites au niveau 9.
- L'option `zstd-c` est active par défaut. Sans elle, par exemple en WebAssembly, l'écriture reste celle de `ruzstd`.
- `gpv base verify` relit toute la base de banc sans problème (43 s).

*Mesure sur B-1M.*

| | Avant (K27) | K28 |
|---|---|---|
| Segments | 2 395 Mo | 1 923 Mo |
| dont index des positions | 1 082 Mo | 821 Mo |
| dont `ix_move` | 332 Mo | 217 Mo |
| Copies d'accès direct | 367 Mo | 268 Mo |
| **Base entière** | **2,95 Go** | **2,38 Go** |
| Compaction complète | 140 s | 79 à 85 s |

Les requêtes ne ralentissent pas : les tables en colonnes ne sont pas compressées, et les écarts observés suivent la charge, de 4,5 à 6,7. Le contrôle par tirage devient même plus rapide, car un morceau des copies d'accès direct se relit plus vite : sur p1, il passe de 46 ms à 33 ms en `sample`.

*Reste pour la cible de 2 Go.* Il manque environ 380 Mo. L'index des positions (821 Mo) est le plus gros poste ; une écriture plus courte des positions, toujours exacte, est à étudier.

**Étude : écriture plus courte des positions (2026-12-10).** Mesurée par un programme d'étude non livré (`work/s4/posstudy`). Il lit les segments de B-1M sans les modifier et recompresse une clé sur dix, par fenêtres de 50 000 clés consécutives, comme la base (blocs `Delta`, Zstandard niveau 3).

| | Brut | Compressé (extrapolé) |
|---|---|---|
| Clés actuelles (40 octets) | 2 855 Mo | 566 Mo (environ 8 octets par position) |
| Clés compactes exactes (occupation, puis un demi-octet par pièce et l'état ; 21,9 octets en moyenne) | 1 560 Mo | 696 Mo (+23 %) |
| Listes d'occurrences | 397 Mo | environ 300 Mo |
| Index entier, simulé (mesuré dans la base : 820 Mo) | — | 862 Mo actuel, 1 002 Mo compact |
| Blocs de 256 Kio, puis de 1 Mio, au lieu de 64 Kio | — | −1,6 %, puis −2,5 % |

La clé actuelle place chaque case au même endroit. Les positions voisines dans l'index partagent ainsi un long préfixe, que la compression exploite très bien. La clé compacte décale tout dès qu'une pièce manque, ce qui casse ce partage. **Résultat négatif, publié tel quel (B07) : l'index des positions exactes est à son plancher pratique.** Descendre à 2 Go demanderait de supprimer I02 (−217 Mo, recherches de coups 1,5 à 2,2 fois plus lentes) ou les copies d'accès direct (−268 Mo, relecture et contrôle par tirage très ralentis).

**Décision de l'utilisateur (2026-12-10).** On garde environ 2,4 Go par million de parties sans rien sacrifier. La cible devient environ 2,5 Go par million de parties, et la piste disque est close.

**K29 — Export Parquet et Arrow (2026-12-10).** Décision (c) de l'utilisateur. Le nouveau module `gpv-export` exporte les parties sélectionnées par une requête `games` (toutes les parties actives par défaut), sous forme de deux tables :
- `games` : une ligne par partie. Elle porte les étiquettes telles qu'écrites, les Elo, la date en texte et en bornes typées (premier et dernier jour possibles), le nombre de demi-coups et la FEN initiale si elle n'est pas standard.
- `moves` : une ligne par demi-coup de la ligne principale, en SAN et en UCI.

Accès : `gpv base export-parquet`, Python (`to_arrow`, `export_parquet`, en local ou par le client HTTP) et `POST /v1/export`. La route HTTP est construite en mémoire et arrêtée au délai des requêtes. Arrow et Parquet ne sont pas liés à la bibliothèque C embarquée : l'hôte prête seulement la base en lecture (`with_base`).

Chaque fichier porte en métadonnées, lisibles par DuckDB, la base, la génération, la requête et l'avertissement qu'**un calcul fait hors de GP-V n'a pas de certificat**.

| B-1M (1 259 487 parties) | Mesure |
|---|---|
| Export complet des deux tables | 110 s |
| `games.parquet` | 26 Mo |
| `moves.parquet` (84 814 141 demi-coups) | 252 Mo |
| Relecture DuckDB : toutes les parties et tous les coups | 0,04 s et 0,42 s |
| Contrôle croisé : `count games where result = "1-0"` | 642 938 dans GP-V (aucune partie inconnue) et dans DuckDB sur l'export |

Les 84,8 M de demi-coups et les 1,26 M de positions initiales donnent bien les 86 M d'occurrences de l'index.

Une première version suivait les pages de 500 lignes : plus de 10 minutes, mesure arrêtée. Chaque page recalculait la réponse depuis le début. La sélection passe donc par `run_all`, en une passe.
