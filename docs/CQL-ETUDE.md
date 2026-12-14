# Étude CQL (QL09) — VQL face au Chess Query Language

5 décembre 2026, tranche S3.7. Statut : **conclusion validée par l'utilisateur** (« ok, continue », 5 décembre 2026) ; Q13 et Q14 sont faites **après G3** (décision de l'utilisateur, 5 décembre 2026).

Exigences : QL09 (étude livrée au plus tard à G3, concluant par compatibilité d'un sous-ensemble, traduction vers GP-V-IR, ou non-adoption) ; §7.1 (Q02, Q11–Q14 réexaminées après l'étude) ; B05 (CQL témoin de recherche pour Q02, Q11–Q14).

Sources : la documentation publique de CQL 6.2 (gadycosteff.com/cql) et de CQLi 1.0.8 (cql64.com), le fichier de licence de l'archive CQLi, et des mesures faites ici. **Aucun code source de CQL ni de CQLi n'a été lu.** CQLi n'a été exécuté que comme processus séparé, dans le conteneur de développement.

## 1. CQL en bref

CQL est un langage de recherche de motifs dans des parties d'échecs. Il a été créé par Lewis Stiller et Gady Costeff ; la version 6.2 est la version courante.

- **Modèle d'évaluation.** Une requête est un filtre. Il est évalué sur chaque position de chaque partie d'un fichier PGN. Une partie est retenue si au moins une de ses positions satisfait le filtre. La sortie est un fichier PGN des parties retenues, où les positions trouvées sont marquées en commentaire.
- **Ligne principale par défaut.** Les variantes ne sont lues qu'avec une option.
- **Familles de filtres** :
  - pièces sur cases et ensembles de cases (`Nd5`, `p[d6,e6]`, `_d5` pour une case vide) ;
  - comptes et matériel (`#Q == 0`, `power`) ;
  - géométrie : attaques, clouages, rayons, cases entre deux pièces, rayons X ;
  - transformations : symétries, échange des couleurs, translations ;
  - suites de positions et de coups : `line`, `path`, `echo`, qui compare deux positions ;
  - coups, échec, mat, pat ;
  - en-têtes : joueur, Elo, année, résultat, ECO ;
  - tri, comptes, variables, fonctions, dictionnaires et chaînes.
- **Pas d'index.** Chaque requête relit le PGN de bout en bout. Le parcours est parallèle.

**CQLi** est une implémentation indépendante, écrite par Robert Gamble. Elle implémente CQL 6.1, avec des extensions : variantes d'échecs, positions imaginaires, `legalposition` et `reachableposition`. Elle annonce plus de 80 000 parties par seconde avec 4 fils. Elle ne lit que du PGN et n'indexe rien. Elle est distribuée en binaires, dont un pour Linux.

## 2. Licences : la spécification se trompe

QL09 affirme : « CQL n'est pas open source, son code n'est donc ni réutilisable ni intégrable ». **C'est inexact** :

| Outil | Licence | Ce qui est distribué |
|---|---|---|
| CQL 6.2 | **MIT**, sauf le sous-répertoire `orig` ; l'analyseur PGN repris de SCID (Shane Hudson) est sous **GPL 2** | sources publiées, binaires Windows et macOS ; pas de binaire Linux |
| CQLi 1.0.8 | **BSD-3** (© 2022-2026 Robert Gamble), vérifiée dans le fichier `LICENSE` de l'archive | binaire, licence et manuel ; aucune source dans l'archive |

Conséquences pour GP-V :
- **CQL.** Un binaire construit avec l'analyseur GPL 2 est soumis à la GPL 2. La partie MIT serait réutilisable en droit, mais elle est livrée mêlée au code GPL. Ce projet ne lit pas de code GPL. Toute reprise passerait donc par une réimplémentation propre, à partir de la documentation seule. C'est d'ailleurs ce que QL09 envisageait.
- **CQLi.** Utilisable comme **oracle en processus séparé**, comme chess.js : il est exécuté, jamais lié ni redistribué. La BSD-3 permettrait même de le redistribuer avec sa notice, mais il n'y en a pas besoin.

La prochaine version de la spécification doit corriger QL09 en ce sens.

## 3. Couverture comparée

| Question (§7.1) | CQL | VQL aujourd'hui | Écart |
|---|---|---|---|
| Q02 position partielle | pièces, cases, ensembles, cases vides, trait, comptes | `pattern { … }` : pièces sur cases, cases interdites (`no`), cases vides, comptes, trait, roques, prise en passant **légale**. Indexé (I07), sans faux négatif | aucun pour Q02. VQL est plus précis sur les roques et la prise en passant |
| Q11 structure de pions | à écrire soi-même, pion par pion ; `flipcolor` pour les deux camps | structures **nommées et versionnées** (`gpv-structures 1`, neuf structures), `for white` / `for black`, ou motif libre sur les pions | VQL fait mieux sur les noms. CQL a des symétries générales (§6) |
| Q12 matériel | `#X`, `power`, comparaisons | `material "KRPkr"` exact, `count` dans un motif. Indexé (I07) | aucun |
| Q13 finale | motifs plus géométrie (opposition, roi dans le carré, etc.), à écrire soi-même | matériel exact et motifs seulement | **CQL va plus loin** : il manque à VQL la géométrie (attaques, distances, rayons) |
| Q14 tactique | `attacks`, `pin`, `ray`, `xray`, `between`, échec et mat, suites de coups | aucun prédicat | **CQL va beaucoup plus loin** |
| Q04, Q05, Q07 suites | `line`, `path`, avec quantificateurs | `line`, `contains moves`, continuations, transpositions, domaines `moves` et `paths` | comparable. CQL a des suites à motifs et non contiguës (Q07, FUTUR) |
| Q16 répétition | à écrire avec `echo` | `repetition >= n` | aucun |
| Q19–Q23 en-têtes | `player`, `elo`, `year`, `result`, `eco`… | prédicats indexés (I03–I05), entités curées, dates à deux modes, logique de Kleene | VQL fait mieux sur les dates incertaines et les entités |
| Explorer, agrégats | tri et comptes sur les parties trouvées | explorateur exact et matérialisé | VQL fait mieux |

En résumé, VQL couvre déjà Q02, Q11 et Q12 avec index. CQL garde une avance nette sur la **géométrie des pièces** (Q13, Q14) et les **transformations**.

## 4. Différences de sémantique

| Point | CQL / CQLi | VQL | Effet |
|---|---|---|---|
| Unité | la partie, retenue si une position satisfait le filtre | `reaches` : idem, position de départ comprise | équivalent |
| Variantes | ignorées par défaut, lues avec `--variations` | domaine séparé (`in game | variations | all`, I06) | équivalent par défaut |
| Partie coupée ou illégale | dépend de l'analyseur : la partie est sautée ou lue jusqu'à l'erreur | parties rejetées ou coupées tracées ; un prédicat non satisfait sur une partie coupée vaut **inconnu** (Kleene) | VQL distingue « faux » d'« on ne sait pas » |
| Prise en passant | case d'en passant de la position | prise **légale** seulement (clé CH02) | rares écarts possibles |
| Erreurs de requête | messages de l'analyseur | refus typé, avec sa cause | — |
| Résultat | un fichier PGN | lignes paginées, curseur lié à la génération, `explain` | VQL est une API ; CQL est un filtre de fichiers |
| Coût | relit tout le PGN | index puis vérification exacte | voir §5 |

## 5. Mesures sur PGN Mentor

**Protocole** (scripts dans `work/s37`, non versionnés) :
- **Corpus** : les 1 465 fichiers PGN de PGN Mentor (3,1 Go). Côté GP-V, ils sont importés dans la base `pgnmentor`, soit 4 806 573 versions actives.
- **Côté VQL** : la requête est exécutée par `run_all` (§5.1), avec le plan et les index I07.
- **Côté CQLi** : CQLi 1.0.8 est lancé sur chaque fichier, avec 3 fils par défaut, sur ligne principale. Sa sortie JSON donne, pour chaque partie retenue, son numéro dans le fichier et ses en-têtes.
- **Rattachement** :
  - CQLi compte comme une partie le texte libre placé entre deux parties (par exemple « Poikovsky / --------- » dans `Biel2008.pgn`). Ses numéros se décalent alors, et la comparaison par rang ne marche pas.
  - Chaque partie de CQLi est donc rattachée à l'enregistrement GP-V du même fichier qui a les mêmes Blancs, Noirs, ronde et date.
  - Quand plusieurs enregistrements ont la même clé (entre 117 et 2 618 cas par requête), on applique le décalage mesuré sur la dernière partie non ambiguë du fichier. Tous les cas ont été résolus ainsi.

| # | VQL | CQL | Parties VQL | Parties CQLi | Communes | VQL (s) | CQLi (s) |
|---|---|---|---|---|---|---|---|
| q1 | `reaches pattern { white N on d5; black P on {d6, e6} }` | `Nd5 p[d6,e6]` | 633 586 | 633 586 | 633 586 | 74,6 | 196 |
| q2 | `reaches structure "isolated queen pawn" for white` | `Pd4 not Pc1-8 not Pe1-8` | 706 654 | 706 654 | 706 654 | 29,3 | 173 |
| q3 | `reaches structure "Carlsbad" for white` | `Pd4 Pe3 not Pc1-8 pc6 pd5 not pe1-8` | 105 918 | 105 918 | 105 918 | 10,7 | 142 |
| q4 | `reaches pattern { count … }` : une tour chacun, ni dame ni pièce mineure | `#Q==0 #q==0 #R==1 #r==1 #B==0 #b==0 #N==0 #n==0` | 493 377 | 493 377 | 493 377 | 24,3 | 190 |
| q5 | `reaches pattern { to move black; white Q on h7; black K on g8 }` | `btm Qh7 kg8` | 36 011 | 36 011 | 36 011 | 54,7 | 145 |
| q6 | `reaches pattern { white B on c4; empty {d5, e6, f7} }` | `Bc4 _d5 _e6 _f7` | 188 970 | 188 970 | 188 970 | 39,3 | 162 |

**Exactitude : les six réponses sont identiques, partie pour partie.** Le premier passage montrait trois écarts sur q2 ; c'étaient des artefacts du rattachement. Les trois en-têtes contiennent `Analysis\ Analyse` : CQLi retire la barre oblique inverse, l'extraction brute la gardait. Il s'agit des mêmes parties : la première du fichier, de part et d'autre. CQLi sert ici d'**oracle indépendant** : un autre auteur, un autre analyseur PGN, un autre générateur de coups. Il confirme les motifs, les structures nommées et les comptes de matériel de VQL sur 4,8 millions de parties.

**Temps.**
- VQL est 2,6 à 13 fois plus rapide.
- L'écart est le plus grand quand l'index est sélectif : les structures (q3, ×13) et le matériel (q4, ×8).
- Il est le plus petit quand le motif porte sur des pièces qu'I07 ne résume pas : dame et roi en q5 (×2,6), cavalier et pion en q1 (×2,6).

Ces temps sont des ordres de grandeur, pas un banc B05 :
- **côté CQLi**, ils comprennent 1 465 lancements du binaire et la lecture du JSON par le script. Sur un seul gros fichier, CQLi annonce 18 000 à 27 000 parties par seconde, ce qui ferait environ 3 minutes pour PGN Mentor. C'est cohérent avec ce qui a été mesuré ;
- **côté VQL**, l'exécution n'utilise qu'un fil, sur un cache disque chaud. Le parallélisme de la vérification exacte reste à faire.

**Limites.**
- PGN Mentor n'a pas de variantes : la comparaison porte sur la ligne principale seulement.
- Les parties rejetées à l'import par GP-V ne sont pas dans la base ; aucun enregistrement n'a été rejeté sur ce corpus.
- Les six requêtes couvrent les filtres que VQL sait exprimer. La géométrie (§6) n'a pas d'équivalent à comparer.

### 5.1 Correctif fait pendant l'étude

La première mesure côté VQL relisait toutes les lignes page après page : 500 lignes par page, curseur à chaque fois. Elle n'avait traité qu'environ 100 000 des 633 586 parties de q1 en 21 minutes. Chaque page refait le plan depuis le début de la liste de candidats d'I07, ce qui rend la relecture complète quadratique.

`vql::exec::run_all` rend toutes les lignes en une seule passe, sans curseur. Le test `pages_cursors_budgets_and_generations` vérifie qu'il donne exactement la concaténation des pages, en plan comme en référence.

Le coût par page reste à corriger pour la pagination ordinaire : il faudrait reprendre la liste de candidats à partir du curseur. La S3.7b ne l'a pas traité ; c'est une tâche ouverte.

## 6. Ce que VQL peut reprendre de CQL

À réimplémenter depuis la documentation, comme prédicats de GP-V-IR évalués sur une position, sous des noms VQL :
1. **Géométrie** : `attacks`, `attacked by`, `pinned`, `ray`, `between`, `xray`, `distance`. C'est le socle de Q13 et Q14.
2. **État** : `check`, `mate`, `stalemate`, nombre de coups légaux.
3. **Transformations** : `for white` / `for black` existe déjà pour les structures. À généraliser à tout motif (`any color`, symétrie gauche–droite, translations), avec les mêmes garanties d'index.
4. **Tactiques et finales nommées**, sur le modèle des structures : une bibliothèque versionnée (`gpv-tactics 1`, `gpv-endings 1`), des définitions exactes affichées par `explain`. Chaque nom porte un test contre CQLi sur le même corpus.

Ces prédicats ne sont pas indexables directement. Ils s'évaluent après un filtre indexé : le matériel (I07) pour une finale, ou la présence des pièces concernées pour une tactique.

## 7. Les trois options de QL09

| Option | Gain | Coût et risque |
|---|---|---|
| **A. Compatibilité d'un sous-ensemble CQL** (VQL accepte de la syntaxe CQL) | les utilisateurs de CQL réutilisent leurs requêtes | deux langages et deux grammaires dans le même moteur ; des sens voisins mais différents (prise en passant, parties coupées, Kleene) ; un sous-ensemble frustre ceux qui attendent tout CQL ; contraire à « un seul langage cohérent » (RFC-20) |
| **B. Traduction CQL → GP-V-IR** (outil séparé, qui refuse ce qu'il ne sait pas traduire) | importer des collections de requêtes CQL existantes ; comparaison automatique | même problème de sous-ensemble ; un outil à maintenir au rythme de CQL ; intérêt limité tant qu'on ne nous le demande pas |
| **C. Non-adoption comme langage, avec reprise des notions** | un seul langage, VQL, avec index, Kleene et pagination ; les notions qui manquent (§6) sont reprises dans sa syntaxe | il faut documenter la correspondance pour les utilisateurs de CQL |

## 8. Conclusion (validée)

**Option C, non-adoption de CQL comme langage**, avec trois engagements :
1. **VQL reste le seul langage de GP-V.** Le document VQL gagne un tableau de correspondance CQL → VQL pour les filtres couverts.
2. **Q13 et Q14 entrent dans VQL** par les prédicats du §6 : géométrie, état, transformations, puis bibliothèques nommées. Proposition de calendrier : après G3, ou dans S3 si l'utilisateur le décide. Q02, Q11 et Q12 sont déjà couverts avec index, sans parcours borné.
3. **CQLi devient le témoin B05 pour les motifs et un oracle indépendant** : même corpus, mêmes parties attendues, écarts expliqués un par un (§5). Il est exécuté en processus séparé, comme chess.js, et n'est jamais lié au moteur.

Corrections à porter dans la prochaine version de la spécification : la licence de CQL (§2), et le statut de Q02, Q11 et Q12, désormais indexés.
