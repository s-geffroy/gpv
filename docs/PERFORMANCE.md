# GP-V — Performances (campagne k30, 10 décembre 2026)

Ce document regroupe toutes les mesures, prises sur le code actuel : place sur disque, écriture, lecture, VQL, et comparaison avec DuckDB et SQLite. Les résultats sont publiés tels qu'ils sont mesurés, y compris là où GP-V est plus lent (B07). L'historique des mesures et leurs analyses détaillées sont dans `docs/BANCS-RESULTATS.md`, le protocole dans `docs/BANCS-PROTOCOLE.md`.

## En bref

| Grandeur (1 259 487 parties) | GP-V |
|---|---|
| Place sur disque | **2,38 Go**, soit environ **1,9 Ko par partie**, sources d'origine comprises |
| Import depuis le PGN compressé | **835 s**, soit **1 509 parties/s** sur un seul cœur ; 2,5 Gio (2,7 Go) de mémoire au plus |
| Mise en forme après l'import (explorateur, compaction, copies d'accès direct) | 220 s |
| Vérification complète de la base | 48 s |
| Ouverture de la base | 109 ms (médiane, cache froid) |
| Lecture d'une partie | 1,1 ms en cache, 2,5 ms à froid (médianes) |
| Export Parquet complet (parties et coups) | 115 s, 278 Mo |
| VQL : écart avec DuckDB | **×1,75** sans contrôle, **×2,41** avec le contrôle par tirage par défaut (moyennes géométriques sur 21 requêtes, meilleurs temps des deux tours). Pris séparément, les tours donnent ×1,51 et ×1,79 sans contrôle, ×2,09 et ×2,42 avec |
| VQL : comptes | identiques à DuckDB et SQLite sur 14 des 15 comptes comparables ; l'écart restant (s1) donne raison à GP-V (voir le §5) |

Décision de l'utilisateur du 10 décembre : l'exactitude passe d'abord, mais la vitesse doit rester dans l'ordre de grandeur de DuckDB, soit **3 fois son temps au plus**. Le critère est respecté en moyenne : ×1,75 et ×2,41.

En revanche, **la cible des 20 ms par requête interactive n'est pas atteinte partout**. Avec le contrôle par défaut, douze requêtes sur vingt-cinq la dépassent au meilleur temps, et **seize en temps médian** (voir le §5).

## 1. Conditions

| Élément | Valeur |
|---|---|
| Corpus | B-1M : les parties classées Lichess de janvier à juillet 2013, 7 fichiers `.pgn.zst` dont les empreintes publiées sont vérifiées, 1 259 487 parties, 84 814 141 demi-coups |
| Machine | VPS (QEMU), AMD EPYC 9354P, 4 cœurs visibles, 15 Gio, disque virtuel ; partagée avec d'autres applications |
| Conteneur de mesure | `gp-v-dev:9`, limité à 3 cœurs et 10 Gio |
| Code | branche `dev/s0-s1` au commit `640f1fe` (K29 compris), compilé en `release` ; module Python construit depuis ce même code |
| Témoins | DuckDB 2.0.1 (nombre de threads par défaut, non relevé) et SQLite 3.54.1, sur le même corpus et avec le même schéma (§8 du protocole) |
| Charge de la machine | **pas calme**. Chaque étape attendait une charge inférieure à 1,5, mais celle-ci est remontée pendant les mesures (médiane 2,07, maximum 3,71 pendant les requêtes de GP-V ; elle n'a pas été relevée pendant celles des témoins, et le journal de la campagne porte une pointe à 7,33). Les temps sont donc des **majorants**. |
| Méthode VQL | 2 tours de 15 répétitions après une requête de chauffe ; on garde le meilleur temps, la meilleure façon d'écarter le bruit des voisins. Les trois moteurs ont tourné dans les mêmes créneaux. |

Données brutes : `work/s4/bench/results/k30/` (hors dépôt). Scripts : `work/s4/bench/k30.sh` et `k30report.py`.

## 2. Place sur disque

| Contenu | Mo | Rôle |
|---|---|---|
| Segments | 1 926 | parties, positions, index |
| dont `positions` | 822 | index exact des positions : 71,9 M positions distinctes, 86 M occurrences, environ 11 octets par position |
| dont `ix_move` | 217 | index des coups (suites de coups) |
| dont `ix_cmoves` | 183 | coups en colonnes (recherche par motif) |
| dont `trajectories` | 143 | lignes de coups de chaque partie |
| dont `versions` | 103 | fiches des parties (étiquettes) |
| dont tous les autres index | 458 | colonnes, signatures, dates, Elo, noms, explorateur, totaux |
| Copies d'accès direct | 268 | relecture rapide d'une partie |
| Sources | 185 | les fichiers PGN d'origine, octet pour octet (preuve et rejeu) |
| **Total** | **2 379** | |

Pour comparer :

| Base | Taille | Ce qu'elle contient |
|---|---|---|
| GP-V | 2,38 Go | positions exactes, sources d'origine, index et contrôle |
| DuckDB | 0,89 Go | parties et positions sous forme de clé hachée sur 8 octets, sans index secondaire, sans les sources |
| SQLite | 4,45 Go | même schéma que DuckDB, avec des index |

La clé hachée de DuckDB et de SQLite peut confondre deux positions. GP-V garde la position entière (CH02).

L'étude du 10 décembre a montré que l'index des positions est à son plancher pratique. L'utilisateur a décidé de garder cette taille (`BANCS-RESULTATS.md` §21). La décision parle d'environ 2,4 Go par million de parties : c'est en fait la taille de toute la base B-1M, qui compte 1,26 million de parties, soit **1,9 Go par million**.

## 3. Écriture

| Étape | Durée | Mémoire max | Remarque |
|---|---|---|---|
| Import des 7 fichiers | 835 s | 2,5 Gio (2,7 Go) | lecture, rejeu légal de chaque coup, index ; un seul cœur |
| Index manquants (`reindex`) | 0 s | — | l'import les a déjà construits |
| Totaux pré-agrégés (`aggregate`) | 3 s | 25 Mo | |
| Explorateur d'ouvertures (`explorer-build`) | 128 s | 68 Mo | |
| Compaction en un segment | 88 s | 36 Mo | Zstandard niveau 3 |
| Nettoyage (`collect`) | 1 s | 20 Mo | |
| Copies d'accès direct (`seek`) | 0 s | — | déjà à jour |
| Vérification complète (`verify`) | 48 s | 19 Mo | aucun problème |
| Réimport d'un fichier déjà présent | 2 s | 116 Mo | rien de nouveau n'est publié (idempotence) |

- **Débit d'import : 1 509 parties/s.** Le 9 décembre, sur une machine moins chargée, l'import avait pris 635 s, soit environ 1 980 parties/s. Le temps de calcul propre à l'import (+57 %) et sa mémoire (de 1 820 à 2 549 Mio) avaient augmenté par rapport au 7 décembre.
- **Régression d'import, mesurée le 14 décembre.** Mêmes 7 fichiers, lots de 1 024 Mio, même machine, un passage par version :

  | Version | Durée | Temps de calcul | Mémoire max | Base |
  |---|---|---|---|---|
  | 7 décembre (`91a1487`) | 552 s | 509 s | 1 819 Mio | 2,15 Go |
  | campagne publiée (`640f1fe`) | 739 s | 706 s | 2 542 Mio | 2,37 Go |
  | 14 décembre | 780 s | 723 s | 2 542 Mio | 2,37 Go |

  L'import coûte donc environ **40 % de calcul en plus** que le 7 décembre. Sur un seul fichier (158 635 parties, 11 versions, deux passages), la hausse apparaît surtout avec les tables en colonnes ajoutées le 9 décembre pour accélérer les requêtes : 43 s avant, 51 à 58 s ensuite. Deux passages d'une même version y diffèrent de 5 s au plus. Le reste des +57 % relevés pendant la campagne ne se retrouve pas avec le même code ; la charge des voisins ce jour-là est l'explication probable, non prouvée.
- **Points de comparaison :**
  - le témoin SQLite a mis 3 220 s à se construire depuis les mêmes fichiers ;
  - DuckDB a été rempli en 20 s, mais par copie de la base SQLite : DuckDB ne lit pas le PGN. Il n'y a donc pas de comparaison d'import directe avec DuckDB.

## 4. Lecture

| Mesure | Résultat |
|---|---|
| Ouverture de la base, cache froid (10 essais) | médiane 109 ms, max 198 ms |
| Lecture d'une partie au hasard, à froid (200 parties) | médiane 2,5 ms, 95 % sous 4,6 ms |
| Même lecture, en cache (400 lectures) | médiane 1,1 ms, 95 % sous 1,3 ms |
| Export Parquet complet (parties et coups) | 115 s ; 26 Mo de parties et 252 Mo de coups ; 1,2 Go de mémoire au plus |
| 3 lecteurs simultanés pendant 120 s (requêtes du banc tirées au hasard) | 22,7 requêtes/s ; médiane 64 ms, 95 % sous 430 ms, max 985 ms |

DuckDB relit l'export complet en 0,04 s (parties) et 0,42 s (coups). Le nombre de parties gagnées par les Blancs (642 938) est identique dans GP-V et dans DuckDB sur l'export (§21).

## 5. VQL face à DuckDB et SQLite

Meilleur temps en millisecondes. « sample » : contrôle par tirage, le mode par défaut, qui rejoue un échantillon des réponses contre les parties enregistrées. « none » : sans ce contrôle.

| Requête | Ce qu'elle cherche | GP-V sample | GP-V none | DuckDB | SQLite | GP-V none / DuckDB |
|---|---|---|---|---|---|---|
| d1 | parties d'un joueur fréquent (page de 20) | 12,4 | 9,6 | 1,8 | 0,4 | 5,2 |
| d2 | parties d'un joueur rare | 10,4 | 7,3 | 4,7 | 0,1 | 1,5 |
| d3 | joueur absent | 7,9 | 5,9 | 4,4 | 0,0 | 1,4 |
| d4 | tournoi contenant « blitz » en mars 2013 | 15,6 | 10,9 | 1,4 | 49,9 | 7,7 |
| d5 | compte des parties d'un joueur fréquent | 17,9 | 17,1 | 4,1 | 0,2 | 4,2 |
| p1 | compte d'une position fréquente | 36,4 | 25,0 | 5,2 | 5,9 | 4,9 |
| p2 | compte d'une position rare | 6,6 | 1,8 | 0,9 | 0,0 | 2,1 |
| p3 | position impossible (zéro certain) | 6,0 | 1,9 | 0,8 | 0,0 | 2,3 |
| p4 | parties d'une position fréquente | 15,3 | 9,0 | 5,9 | 0,0 | 1,5 |
| s1 | suite de coups fréquente, n'importe où dans la partie | 123,7 | 121,8 | 247,4 | 1 337,5 | **0,49** |
| s2 | suite de coups rare | 129,1 | 127,2 | 235,5 | 1 357,4 | **0,54** |
| s3 | suite de coups absente | 126,8 | 111,1 | 223,2 | 1 281,1 | **0,50** |
| s4 | début de partie donné | 8,6 | 5,0 | 16,3 | 0,1 | **0,31** |
| m1 | Elo, résultat et début de partie | 96,2 | 78,6 | 59,7 | 2 381,0 | 1,3 |
| m2 | joueur, suite de coups et mois | 24,5 | 23,2 | 62,4 | 12,2 | **0,37** |
| m3 | joueur rare, Elo ≥ 2900 | 19,8 | 16,1 | 0,5 | 0,0 | 33,8 |
| m4 | Elo ≥ 2000 des deux côtés, finale tour et pion contre tour | 83,6 | 70,6 | — | — | — |
| o1 | code ECO C60 | 45,0 | 40,3 | — | — | — |
| o2 | coups joués après 1.e4 (explorateur) | 188,1 | 155,9 | 46,7 | 1 494,7 | 3,3 |
| o3 | nom d'ouverture | 55,6 | 44,7 | — | — | — |
| o4 | coups après 1.e4, avec 3 coups de suite | 64,1 | 59,2 | — | — | — |
| t1 | toutes les parties | 0,7 | 0,7 | 0,4 | 8,4 | 1,9 |
| t2 | « 1-0 » et Elo blanc ≥ 1800 | 2,8 | 2,4 | 2,8 | 772,7 | **0,85** |
| t3 | plus de 80 demi-coups et nulle | 0,7 | 0,7 | 2,3 | 302,6 | **0,30** |
| t4 | dates certaines de février à avril, Elo noir < 1400 | 22,7 | 13,6 | 1,5 | 121,7 | 9,0 |

« — » : le témoin n'a pas d'équivalent (motif de matériel, classification des ouvertures, continuations).

**Moyennes géométriques sur les 21 requêtes communes :**

| Rapport | Valeur |
|---|---|
| GP-V / DuckDB, sans contrôle | **1,75** |
| GP-V / DuckDB, avec contrôle par tirage | **2,41** |
| GP-V sans contrôle / SQLite | 1,83 |

**Comptes.** Sur les 15 comptes comparables, les trois moteurs donnent le même nombre, sauf pour **s1**. Quatre valent zéro (m2, m3, p3, s3) : ils vérifient l'absence, pas un nombre. GP-V y trouve 9 624 parties, DuckDB et SQLite 9 618.

Les 6 parties en plus jouent `Nxf3` (une prise en f3), puis Nc6 Bb5 a6. La requête désigne le coup du cavalier en f3, et GP-V le reconnaît dans la position, prise comprise. Les témoins comparent du texte et le manquent. **GP-V a raison** (§8 de `BANCS-RESULTATS.md`).

Les requêtes de page (d1 à d4, p4, s4) rendent des lignes ; seul leur temps est comparé.

**Où GP-V est plus rapide :**
- les suites de coups (s1 à s3) : deux fois plus vite que DuckDB, dix fois plus vite que SQLite ;
- les débuts de partie (s4) ;
- les comptes servis par les totaux (t2, t3) ;
- la requête combinée m2.

**Où GP-V est nettement plus lent que DuckDB :**

| Requête | Écart (sans contrôle) | Cause |
|---|---|---|
| m3 | ×34 | joueur rare croisé avec l'Elo : 16 ms contre 0,5 ms ; cause non analysée |
| t4 | ×9 | dates certaines croisées avec l'Elo ; cause non analysée |
| d4 | ×8 | sous-chaîne dans le nom du tournoi ; cause non analysée |
| d1, d5, p1 | ×4 à ×5 | |
| o2 | ×3,3 | explorateur après 1.e4 : 156 ms sans contrôle au meilleur temps (médiane de 181 à 205 ms selon le tour), 188 ms avec ; la cible de 160 ms n'est donc pas tenue avec le contrôle par défaut |

En temps absolu, douze requêtes dépassent 20 ms avec le contrôle par défaut, au meilleur temps : p1, s1 à s3, m1, m2, m4, o1 à o4 et t4. En temps médian, elles sont seize. Les requêtes de suite de coups (environ 120 ms) restent pourtant plus rapides que les deux témoins.

**Coût du contrôle par tirage.** Il coûte de 0 à 18 ms par requête (m1), et 32 ms sur o2. Sur les petites requêtes, c'est la plus grande part du temps (p2, p3 : 6 ms au lieu de 2).

## 6. Ce qui reste à mesurer

- **Une machine calme ou dédiée.** Toutes les mesures ci-dessus ont été prises sous une charge de 1,4 à 3,7, avec une pointe à 7,3, venant d'autres applications. Elles sont étiquetées « VPS, indicatif ».
- **Un PC du profil Desktop** (R04 : 4 à 8 cœurs, 16 Go, NVMe) et **Windows**, rattachés à la porte G4.
- **Les requêtes à froid**, juste après un redémarrage : les temps ci-dessus sont à chaud.
- **Une échelle supérieure** (10 M parties, puis 100 M) : non mesurée sur cette version.
