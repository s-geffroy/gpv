# VQL 0.1 — référence du langage

VQL (*Variations Query Language*) est le langage de requête de GP-V (*Graphe Positions-Variantes*). Cette page en est la référence normative pour la version 0.1, livrée par la tranche S3.1.

**Valeurs par défaut** (décision de l'utilisateur, Q4, 4 décembre 2026) : celles du topo sont **définitives pour la version 0.1**. Les voici :
- une date se qualifie toujours explicitement, `certain` ou `possible`, sans valeur implicite ;
- une continuation a une longueur exacte ;
- la recherche porte sur la ligne principale seulement ;
- une page compte 100 lignes, 500 au plus ;
- seules les versions actives sont vues.

## 1. Deux formes, une représentation

Une requête s'écrit de deux façons, qui donnent exactement la même représentation, **GP-V-IR** (`gpv_core::vql::Query`, version `0.3` ; le moteur lit encore `0.1` et `0.2`. 0.2 a ajouté des prédicats (§3.4 bis), 0.3 les champs `reverse` et `group` (§3.6, §3.6 ter) ; une requête plus ancienne garde son sens) :
- en **texte**, pour un humain : `gpv query BASE "games where …"` ;
- en **JSON**, pour un programme : `gpv query BASE requete.json --json`.

La forme JSON est la sérialisation de GP-V-IR. Elle permet de transmettre des critères structurés sans concaténer de chaînes (FIN13). `--ir` affiche la représentation compilée sans exécuter la requête.

Les requêtes sont en lecture seule. Import, curation et purge sont des opérations distinctes (QL01).

## 2. Grammaire

```text
query   := ["explain"] ["count"] ("games" | "game" | "occurrences" | "moves")
           ["in" ("game" | "variations" | "all")]
           ["where" expr] ["continue" ["up" "to"] INT]
           [["group"] "by" ("result" | "year" | "month" | "event" | "white" | "black" | "move")]
           ["order" "by" ("id" | "date" | "elo") ["asc" | "desc"]] ["limit" INT]
           ["verify" ("none" | "sample" | "full")]
         | ["explain"] ["count"] "paths" "from" "fen" STR "to" "fen" STR
           "within" INT ["where" expr] ["limit" INT]
expr    := and ("or" and)*
and     := unary ("and" unary)*
unary   := "not" unary | "(" expr ")" | FIELD "is" ["not"] "unknown" | pred
pred    := ("white" | "black" | "player") TEXTOP STR
         | ("white" | "black" | "player") "id" INT ["with" "links"]
         | "result" ("=" | "!=") ("\"1-0\"" | "\"0-1\"" | "\"1/2-1/2\"" | "\"*\"" | "1-0" | "0-1" | "draw")
         | "date" ("certain" | "possible") ("in" (DATE [".." [DATE]] | ".." DATE)
                                          | ("since" | "from" | "until" | "after" | "before") DATE)
         | "tag" STR TEXTOP STR
         | ("event" | "site" | "eco" | "opening" | "round") TEXTOP STR
         | "elo" "." ("white" | "black") CMP INT
         | "plies" CMP INT
         | "position" "=" ["fen"] STR
         | "line" STR
         | "contains" "moves" STR ("then" STR)*
         | "move" STR
         | "repetition" ">=" INT
         | "source" TEXTOP STR | "source" "id" INT
         | "shares" "moves" | "linked"
         | "reaches" "line" STR
         | "reaches" "pawns" ("fen" STR | "{" "white" SQUARE* ";" "black" SQUARE* [";"] "}")
         | "reaches" "opening" TEXTOP STR
         | "classification" TEXTOP STR
         | "classification" "eco" (TEXTOP STR | "in" STR ".." STR)
         | ["reaches"] "structure" STR ["for" ("white" | "black")]
         | ["reaches"] "material" STR
         | ["reaches"] "pattern" "{" item (";" item)* [";"] "}"
item    := COLOR PIECE "on" squares
         | "no" COLOR PIECE "on" squares
         | "empty" squares
         | "count" COLOR PIECE CMP INT
         | "to" "move" COLOR
         | "castling" ("=" | "has" | "lacks") STR
         | "ep" ("on" SQUARE | "none")
squares := SQUARE | "{" SQUARE ("," SQUARE)* "}" | "file" ("a" | "b" | "c" | "d" | "e" | "f" | "g" | "h")
COLOR   := "white" | "black"
PIECE   := "K" | "Q" | "R" | "B" | "N" | "P"
FIELD   := "white" | "black" | "date" | "result" | "elo.white" | "elo.black"
CMP     := "<" | "<=" | "=" | "!=" | ">=" | ">"
TEXTOP  := "=" (exact) | "~" (contains; ignores case and accents) | "!=" (not "=")
DATE    := YYYY | YYYY.MM | YYYY.MM.DD   ("-" accepted instead of ".")
STR     := text between straight double quotes; escapes \" and \\ only
--      starts a comment, to the end of the line; keywords ignore case
```

Règles lexicales :
- les mots-clés ne tiennent pas compte de la casse ;
- les chaînes s'écrivent entre guillemets droits ; seuls `\"` et `\\` sont des échappements ;
- `--` ouvre un commentaire jusqu'à la fin de la ligne.

Limites : texte de 64 Kio au plus, imbrication de 64 niveaux au plus. Une erreur de syntaxe indique sa position en octets et sa cause.

**Raccourcis (K15).** Ils ne changent pas la représentation : `explain` et le JSON montrent la forme complète.

| On peut écrire | Équivaut à |
|---|---|
| `game where …` | `games where …` |
| `result = 1-0`, `result = 0-1` | `result = "1-0"`, `result = "0-1"` |
| `result = draw` | `result = "1/2-1/2"` |
| `white != "x"`, `result != 1-0`, `tag "T" != "v"` | `not white = "x"`, etc. |
| `position = "FEN"` | `position = fen "FEN"` |

**Erreurs qui disent quoi écrire (K15).** Chaque erreur de syntaxe est montrée sous la ligne fautive avec un `^`, dans la ligne de commande, en C, en Python et par HTTP. Elle propose la bonne forme :
- nom sans guillemets (`white = Carlsen` → `"Carlsen"`), `==`, `contains`, `&`, `|` ;
- `elo > 2500` → `elo.white` ou `elo.black` ;
- `date = …`, `year = 2013` → `date certain in …` ou `date possible in …` ;
- `moves …` → `line`, `contains moves` ou `plies` ;
- `timecontrol` → `tag "TimeControl"` ;
- `desc`, `group by`, et une faute de frappe (« did you mean `result` ? »).

Une page compte 500 lignes au plus : au-delà, le message renvoie au curseur `next` et à `rows()`.

Une recherche tolérante (`~`) sur un texte présent dans plus de 4 096 valeurs du dictionnaire (par exemple `site ~ "lichess"`, où chaque partie a sa propre URL) n'utilise pas l'index : elle est évaluée partie par partie, et une page s'arrête dès qu'elle est pleine.

## 3. Sémantique

### 3.1 Domaine et lignes (QL03)

| Domaine | Une ligne de résultat par | Remarque |
|---|---|---|
| `games` | partie, dans sa version active | |
| `occurrences` | couple (version, demi-coup *i*) : la position atteinte après *i* demi-coups (0 = position initiale) | La conjonction de tête doit contenir un **prédicat de ligne** : `position = fen` ou `move` |
| `moves` | couple (version, demi-coup *i*) : le coup joué depuis la position *i* ; la ligne donne ce coup en SAN canonique (`san`) | Idem |
| `paths` | chemin distinct entre deux positions (§3.7) | `from`, `to` et `within` sont obligatoires |

**Prédicats de ligne.** Dans `occurrences` et `moves`, `position = fen` et `move "…"` portent sur le demi-coup de la ligne de résultat. Tous les autres prédicats portent sur la partie. Dans `games`, `position` signifie « atteinte à au moins un demi-coup » et `move` « jouée au moins une fois ». Exemple : `moves where move "Nf6" and event = "Wch"` donne un résultat par Cf6 joué dans une partie de cet événement.

**Continuation (G05, FIN05).** `continue k` ajoute à chaque ligne de résultat les `k` coups qui suivent son demi-coup dans la même version (`line`, en SAN canonique). Il n'y a jamais de passage d'une partie à une autre.
- **Longueur exacte** (par défaut, A06) : une ligne qui n'a pas `k` coups devant elle est écartée. C'est aussi le cas d'une partie coupée, dont la suite est inconnue.
- `continue up to k` : jusqu'à `k` coups, en s'arrêtant à la fin de la ligne principale.
- `k = 0` n'est permis que dans `occurrences`, et doit être écrit explicitement. Il garde alors toutes les occurrences, y compris celles qui finissent la partie. Dans `moves`, `k` vaut au moins 1.
- `k` vaut au plus 40.

**Comptes (QL03).** `count` donne le nombre de lignes (`count`) et, à part, le nombre de parties distinctes (`games`) : une partie peut fournir plusieurs occurrences.

Le domaine se limite aux **versions actives** de la génération épinglée. Une partie retirée en sort. Les liens de curation ne sont pas suivis.

### 3.1 bis Variantes d'analyse (G10, Q09, CH07)

Une variante d'analyse (RAV) n'est jamais une occurrence jouée. Une requête positionnelle déclare donc où elle cherche :

| Clause | Positions cherchées | Index |
|---|---|---|
| `in game` (défaut) | ligne principale | I01 |
| `in variations` | variantes d'analyse seulement | I06 |
| `in all` | les deux | I01 + I06 |

- **Départ d'une variante (CH07).** Une variante écrite après le coup *mᵢ* est une alternative à *mᵢ* : elle part de la position d'avant ce coup. Les variantes imbriquées suivent la même règle. La position de départ appartient à la ligne parente, et n'est donc pas une occurrence de la variante. Ses occurrences sont les positions qui suivent chacun de ses coups.
- **Coup nul.** `--` n'est admis que dans une variante. Il y est rejoué ; dans `moves`, il s'écrit `--`. Un coup nul joué en échec arrête la variante.
- **Lignes de résultat.** En dehors de `in game`, chaque ligne porte `origin` (`game` ou `variation`). Une ligne de variante porte aussi `variation` :
  - `rank` : rang de la variante dans le document, à partir de 1, dans l'ordre de lecture ;
  - `path` : rangs de la plus externe jusqu'à elle ;
  - `start_ply` : demi-coup absolu de sa position de départ.

  Son `ply` est le demi-coup absolu de la position (départ + rang dans la variante). Pour `moves`, c'est celui du coup.
- **Ce qui est permis en 0.1.** Hors `in game`, le seul prédicat positionnel est `position = fen`. `move`, `line`, `contains moves`, `repetition`, `pattern`, `material`, `structure`, `opening`, `classification` et `plies` sont refusés : ils restent définis sur la ligne principale. Les prédicats de partie (joueurs, dates, étiquettes, dont `Annotator`) se combinent librement. `occurrences` et `moves` exigent `position = fen` dans la conjonction de tête. `paths` reste limité à la ligne principale.
- **Explorateur et statistiques.** Ils ne comptent jamais les variantes (EXP01, `docs/EXPLORER.md`).

### 3.2 Logique à trois valeurs (QL04, FIN14)

Chaque prédicat vaut **vrai**, **faux** ou **inconnu** :
- `and` et `or` suivent la logique de Kleene forte ;
- `not` laisse inconnu ce qui est inconnu ;
- `where` ne retient que le **vrai** ;
- `x is unknown` et `x is not unknown` donnent toujours vrai ou faux.

Un prédicat est inconnu dans les cas suivants :
- **Valeur absente.** Nom `?`, date absente ou invalide (`2019` n'est pas une date PGN), résultat inexploitable, classement absent, étiquette absente.
- **Ligne principale coupée** (import en mode partiel). Un prédicat sur les coups qui n'est pas satisfait par le préfixe connu est inconnu, et non faux, car la suite n'est pas connue. Le prédicat `plies` suit la même règle : il est vrai si le préfixe suffit, sinon il est inconnu.

### 3.3 Dates partielles (FIN14)

Une date PGN désigne une période : `2016.??.??` couvre toute l'année 2016. Une borne de requête désigne aussi une période : `2015` va du 1er janvier au 31 décembre 2015.

| Mode | La date de la partie est retenue si… | Exemple : `2016.03.??` dans `2016.03.10..2016.04` |
|---|---|---|
| `certain` | sa période est entièrement dans l'intervalle | faux (le 1er mars précède le 10) |
| `possible` | sa période rencontre l'intervalle | vrai |

**Quelle date.** La date d'une partie est celle de l'étiquette `Date`. Quand `Date` est absente ou inconnue (`????.??.??`), une base créée depuis le 2026-12-08 lit `UTCDate` à la place : les dumps Lichess de 2013 n'ont que cette étiquette. Une base plus ancienne garde la règle « `Date` seule » jusqu'à sa reconstruction (`docs/FORMAT.md` §5, `date_rule`). La colonne `date` des lignes montre la date retenue.

**Périodes ouvertes (K16).** Elles s'écrivent avec le même mode :

| On écrit | Période |
|---|---|
| `date certain since 2013.03` (ou `from`) | de mars 2013 à la fin des temps (`2013.03..9999`) |
| `date certain until 2013` | jusqu'à la fin de 2013 (`0001..2013`) |
| `date certain after 2013.03.01` | à partir du lendemain, le 2 mars 2013 |
| `date certain before 2013.03` | jusqu'au mois précédent, février 2013 |
| `date certain in 2013..`, `date certain in ..2013` | comme `since 2013`, `until 2013` |

`after` et `before` sont stricts et suivent la précision de la date écrite : jour, mois ou année suivants ou précédents. Les années bissextiles sont prises en compte. `explain` et le JSON montrent la période explicite.

Le mode est **obligatoire** : `date in …` est refusé avec un message qui l'explique. Le calendrier est grégorien proleptique. La base ne connaît pas encore de déclaration de calendrier julien par partie ; quand la curation en offrira une, la conversion se fera à cet endroit.

### 3.4 Noms et textes

- `=` : égalité après normalisation de recherche (NFC, espaces réduits) : `"Carlsen,  Magnus"` vaut `"Carlsen, Magnus"`.
- `~` : contenance, sans tenir compte de la casse ni des accents : `~ "anand"` trouve « Ánand ».

Un nom n'est jamais une identité : PGN Mentor écrit « Carlsen,M », que `= "Carlsen, Magnus"` ne trouve pas. Pour chercher une **personne**, il faut passer par l'entité curée :

| Prédicat | Vrai si… |
|---|---|
| `white id 12` | une mention du côté blanc est attribuée par la curation à l'entité joueur 12 |
| `player id 12 with links` | idem, sur l'un ou l'autre côté, pour 12 ou pour un joueur relié à 12 par un lien `SameEntity` actif |

Un côté dont aucune mention n'est attribuée vaut **inconnu**, et non faux : on ne sait pas qui l'a joué. Une entité inexistante est une erreur.

### 3.4 bis Provenance, doublons et liens (Q29, Q39 ; porte G3, GP-V-IR 0.2)

| Prédicat | Vrai si… |
|---|---|
| `source = "tour/round1.pgn"` | la version a été lue dans une source dont l'origine vaut ce texte (même normalisation que les noms) |
| `source ~ "round1"` | l'origine de sa source contient ce texte (casse et accents ignorés) |
| `source id 7` | la version a été lue dans la source 7 |
| `shares moves` | une autre version active, d'une **autre** partie, a exactement les mêmes coups depuis la même position (trajectoire partagée, DQ02) |
| `linked` | la partie a un lien de curation actif vers une autre partie : même rencontre, doublon, correction, fragment, continuation, rejeu (CUR02) |

- L'**origine** est celle notée à l'import : le chemin du fichier (CLI) ou le paramètre `origin` (API).
- Ces prédicats ne valent **jamais inconnu**, et `not` en donne le complément exact.
- Une source inexistante (`source id`) est une erreur.
- `source` est un **accès ciblé** : le plan lit les observations des sources retenues, puis vérifie. `shares moves` et `linked` se vérifient partie par partie ; combinez-les avec un critère indexé sur une grande base.
- La provenance complète d'une partie (source, position dans la source, empreinte) reste lisible par `gpv base export --annotated`.

### 3.5 Coups et positions

| Prédicat | Sens |
|---|---|
| `position = fen "…"` | la ligne principale atteint la position exacte (CH02 : pièces, trait, roques, prise en passant), demi-coup 0 compris |
| `line "e4 c5 Nf3 d6"` | la partie part de la position initiale standard et commence par ces coups ; les numéros de coups sont permis |
| `contains moves "Nd5 exd5"` | ces coups sont joués consécutivement quelque part dans la ligne principale, résolus dans chaque position essayée |
| `contains moves "Nf3" then "Nd5 exd5" then "Bxf7"` | chaque groupe est joué consécutivement, les groupes dans cet ordre, avec autant de demi-coups qu'on veut entre deux groupes |
| `reaches line "c4 e6 d4 Nf6"` | la ligne principale atteint la position obtenue en jouant ces coups depuis la position initiale, **quel que soit l'ordre des coups** (transposition) ; c'est `position = fen` de cette position, et la forme JSON est celle-là |
| `reaches pattern { … }` | une position de la ligne principale satisfait **tous** les éléments du motif (§3.5 ter) |
| `reaches material "KRPkr"` | une position a exactement ce matériel (majuscules : Blancs ; minuscules : Noirs ; rois compris) |
| `reaches opening = "…"`, `reaches opening ~ "…"` | une position atteinte porte ce nom d'ouverture (§3.8) |
| `classification = / ~ "…"`, `classification eco = / ~ "…"`, `classification eco in "B90".."B99"` | le classement d'ouverture de la partie (§3.8) |
| `[reaches] structure "…" [for white \| for black]` | une position atteinte a cette structure de pions nommée (§3.8) |

Dans `occurrences` et `moves`, `pattern`, `material`, `opening` et `structure` sont des **prédicats de ligne**, comme `position` et `move` : ils portent sur la position du demi-coup de la ligne de résultat. Exemple : `occurrences where reaches structure "Carlsbad" continue 3` donne chaque position Carlsbad et les trois coups qui suivent.

### 3.5 ter Motif partiel (FIN06)

Un motif décrit une position partielle. Ce qu'il ne mentionne pas n'est **pas contraint**. C'est différent d'une absence, qui s'écrit toujours explicitement (`empty`, `no`, `count … = 0`, `ep none`, `castling = "-"`).

| Élément | Vrai si, dans la position |
|---|---|
| `white N on d5`, `black P on {d6, e6}` | une pièce de ce type et de cette couleur est sur **au moins une** des cases |
| `no white P on file c`, `no black B on {c8, f5}` | aucune pièce de ce type et de cette couleur n'est sur **aucune** des cases (cases interdites) |
| `empty {d4, e4}` | **toutes** les cases sont vides |
| `count white R >= 2`, `count black Q = 0` | nombre de pièces de ce type et de cette couleur, avec `<`, `<=`, `=`, `!=`, `>=`, `>` |
| `to move white` | le trait est aux Blancs (une fois au plus par motif) |
| `castling = "Kq"`, `castling = "-"` | exactement ces droits de roque (lettres FEN `KQkq` ; `-` : aucun) |
| `castling has "K"`, `castling lacks "Qq"` | au moins ces droits ; aucun de ces droits |
| `ep on d6`, `ep none` | une prise en passant **légale** vers cette case existe ; aucune n'existe. C'est la convention de la clé exacte (CH02) : une case en passant sans prise possible ne compte pas |

`file c` désigne les huit cases de la colonne. Toute erreur de motif est refusée avec sa cause : couleur ou case invalide, `ep` hors des rangées 3 et 6, trait ou en passant donnés deux fois, `castling has "-"`.

Les variantes d'analyse ne sont pas des occurrences jouées (CH07). Elles entreront dans le domaine `variantes` avec I06 (S3.5).

### 3.5 bis Répétitions (Q16)

`repetition >= n` (avec `n` ≥ 2) est vrai si une même position (clé exacte CH02 : pièces, trait, droits de roque, prise en passant) apparaît au moins `n` fois dans la ligne principale. C'est une **répétition observée**, pas une réclamation de nulle (`docs/CONTROLES.md`).

### 3.8 Noms : ouvertures et structures de pions (Q08, Q11)

Un nom remplace une définition exacte tirée d'une **bibliothèque versionnée** compilée dans GP-V. Ce n'est jamais une heuristique cachée : `explain` affiche la version de la bibliothèque (`plan.library`). Deux bases qui utilisent la même version de GP-V donnent le même résultat.

**Ouvertures.** La source est `lichess-org/chess-openings`, commit `48a8c0e`, sous licence CC0-1.0 ; provenance et empreintes sont dans `crates/gpv-core/data/openings/SOURCE.md`. Elle compte 3 865 lignes : code ECO, nom, coups depuis la position initiale. La position atteinte par ces coups **porte** le nom.
- `reaches opening = "Sicilian Defense: Najdorf Variation"` : une position atteinte porte ce nom (`=` exact après normalisation des espaces, `~` sous-chaîne sans casse ni accents). Plusieurs lignes peuvent porter le même nom : toutes leurs positions comptent.
- `classification …` : le **classement** de la partie est le nom de la **dernière position nommée** de sa ligne principale, comme sur l'explorateur Lichess. Il reconnaît donc les transpositions, puisqu'il juge des positions et non des ordres de coups.
  - Quand la source nomme deux fois la même position, la première ligne, dans l'ordre des fichiers `a` à `e`, l'emporte.
  - Une partie sans position nommée n'a pas de classement : le prédicat y est faux. Une partie **coupée** vaut « inconnu », car sa suite pourrait atteindre une position nommée plus tard.
- `classification eco ~ "B9"` est un préfixe ; `classification eco in "B90".."B99"` est un intervalle, bornes comprises.
- Les étiquettes `Opening` et `ECO` de l'en-tête sont d'autres champs (`opening = …`, `eco = …`, §3.4) : elles disent ce qu'a écrit la source, pas ce que les coups atteignent.

**Structures de pions** (bibliothèque `gpv-structures 1`, `vql::library::STRUCTURES`). Chaque structure est un **motif sur les pions seuls**, écrit du point de vue du camp qui la possède, comme s'il avait les Blancs. `for black` échange les couleurs et renverse les rangées ; sans `for`, l'un ou l'autre camp convient.

| Nom (alias) | Définition (camp qui la possède = Blancs) | Ce qu'elle laisse libre |
|---|---|---|
| `isolated queen pawn` (`IQP`, `isolani`) | pion blanc en d4 ; aucun pion blanc en colonnes c et e | les pions noirs |
| `Carlsbad` | pions blancs en d4 et e3, aucun en colonne c ; pions noirs en c6 et d5, aucun en colonne e | les ailes (attaque de minorité possible) |
| `hanging pawns` | pions blancs en c4 et d4, aucun en colonnes b et e ; aucun pion noir en colonnes c et d | le reste |
| `Maroczy bind` (`Maroczy`) | pions blancs en c4 et e4, aucun en colonne d ; pion noir en d6 ou d7, aucun en colonne c | le reste |
| `hedgehog` | pions blancs en a3, b3, d3, e3, aucun en colonne c ; pions noirs en c5 et e5, aucun en colonne d | le reste ; dans les ouvertures, c'est le plus souvent `for black` |
| `Scheveningen` (`small centre`) | pions blancs en d3 et e3, aucun en colonne c ; pion noir en e5, aucun en colonne d | le reste ; le plus souvent `for black` |
| `Stonewall` | pions blancs en c3, d4, e3, f4 | les pions noirs |
| `French chain` | pions blancs en d4 et e5 ; pions noirs en d5 et e6 | le reste |
| `King's Indian chain` (`KID chain`) | pions blancs en d5 et e4 ; pions noirs en d6 et e5 | le reste |

**Structure exacte.** `reaches pawns { white a2 b2 c2 e4 f2 g2 h2; black a7 b7 d6 e7 f7 g7 h7 }` est vrai si une position de la ligne principale a **exactement** ces pions : un pion de chaque couleur sur chaque case donnée, aucun autre. Les autres pièces, le trait et les roques sont libres. `reaches pawns fen "…"` prend la structure de pions d'une position donnée en FEN : c'est la recherche « même squelette de pions que cette position ». Les deux formes s'écrivent comme le motif `{ white P on a2; …; count white P = 7; … }` ; c'est cette forme qu'affichent `explain` et le JSON. Un pion est refusé en rangée 1 ou 8, de même qu'une case donnée deux fois ou plus de huit pions d'un camp. Pour une structure **partielle** (« pions en d4 et e3, aucun en colonne c », le reste libre), on écrit un motif (§3.5 ter) ou on emploie un nom de la bibliothèque ci-dessus.

La **tolérance** fait partie de la définition, jamais de l'outil. Une autre tolérance, par exemple « pion noir en b7 ou b6 », s'écrit comme un autre motif. Les tactiques nommées viendront après l'étude CQL (QL09), comme le prévoit le topo.

### 3.6 Ordre, pages et curseurs (QL05, QL06, FIN12)

- **Ordre total.**
  - `order by id` (défaut) : version active, puis demi-coup. Une partie n'a qu'une version active ; l'identifiant de partie ne diffère de celui de sa version que si la partie a été corrigée. Cet ordre permet d'**arrêter une page dès qu'elle est pleine**, et de sauter, sans les examiner, les versions qui précèdent le curseur.
  - `order by date` : début de la période de la date ; les dates inconnues viennent en dernier ; les égalités sont départagées par les identifiants.
  - `order by elo` : somme des deux classements, décroissante (même ordre que leur moyenne). Les parties où un classement manque viennent en dernier. Les égalités sont départagées par la fin de la période de la date, la plus récente d'abord, puis par les identifiants. C'est l'ordre des parties de référence de l'explorateur.
  - **Sens (K16).** `desc` et `asc` après la clé : `order by date desc` (fin de période la plus récente d'abord), `order by elo asc` (les plus faibles d'abord), `order by id desc`. Les dates et classements inconnus restent en dernier ; les égalités restent départagées par les identifiants croissants. Dans GP-V-IR, c'est `"reverse": true`, qui inverse le sens par défaut de la clé. Seul `order by id` croissant permet l'arrêt anticipé.
- **Taille de page.** 100 par défaut, 500 au plus ; au-delà, la requête est refusée.
- **Arrêt anticipé.** En ordre `id`, une page s'arrête dès qu'elle a une ligne de plus que sa taille : c'est ce qui prouve qu'une page suivante existe. En ordre `date`, il faut examiner tous les candidats.
- **Curseur.** La réponse donne `next`, un curseur opaque lié à la **génération** et à la **requête** (empreinte de GP-V-IR, hors `limit` et `after`). Il est refusé :
  - sur une autre génération (« relancez la requête ») : jamais de reprise silencieuse sur un autre instantané ;
  - sur une autre requête.
- **Budget.** `--budget N` borne le nombre de versions examinées. S'il est épuisé, la requête échoue, à moins que `--partial` soit demandé. Dans ce cas, la réponse porte `completeness: "incomplete"` et `coverage`, qui indique ce qui a été couvert. Aucune troncature n'est silencieuse.
- **`count`.** Nombre exact de lignes, sans les lignes elles-mêmes.
- **Toutes les lignes en une passe** (bibliothèque : `vql::exec::run_all`). Ni page ni curseur : `limit` et `after` sont ignorés, et toutes les lignes sont gardées en mémoire. C'est pour un export ou un outil qui veut la réponse entière : enchaîner les pages recalcule à chaque page la liste des candidats depuis son début (S3.7, `docs/CQL-ETUDE.md` §5.1).

Toute réponse porte : `base`, `generation`, `scope`, `domain`, `order`, `rows`, `next`, `completeness`, et `certificate` (§3.6 bis ; pas pour le domaine `paths`).

### 3.6 ter Comptes groupés (K16)

`count games where … by KEY` (ou `group by KEY`) donne un compte par valeur de la clé au lieu d'un total. La clé est `result`, `year`, `month`, `event`, `white` ou `black`. Pour `count moves where position = … by move`, c'est le coup joué : un explorateur d'ouverture, avec le nombre de coups et de parties par coup.

```text
count games where elo.white >= 2000 by result
count games where player ~ "carlsen" by year limit 20
count moves where position = fen "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1" by move
```

- **Réponse.** `groups` : une liste de `{key, count, games}`, du plus grand groupe au plus petit (égalités par clé). Elle compte au plus `limit` groupes (100 par défaut, 500 au plus), et `groups_total` donne leur nombre total. `count` et `games` restent les totaux de la requête.
- **Valeur inconnue.** Une valeur absente ou inconnue (date non PGN, `?`) forme le groupe `?` : rien n'est perdu ni deviné. L'année et le mois sont ceux de la date que lit le moteur (§3.3).
- **Certitude.** Le certificat est celui de la requête entière. Un résultat sans groupe est un zéro, certain ou non, comme sans regroupement.
- **Coût.** En général, toutes les lignes de la requête sont lues, comme pour une liste complète. Deux cas vont plus vite, avec la même réponse :
  - `by result`, `by year`, `by month` sur `count games`, quand les conditions ne portent que sur les fiches (résultat, classements, date, longueur) : un seul passage sur `ix_fact` (0,7 s sur un million de parties au lieu de 15 s) ;
  - `count moves where position = fen "…" by move` seul, quand l'explorateur est précalculé pour cette position (`docs/EXPLORER.md` §3) : les comptes viennent des agrégats, mis à jour des parties publiées depuis (1,5 s après 1.e4 au lieu de 18 s).

  Dans les deux cas, le total est recompté par la requête sans regroupement, qui donne aussi le certificat. Si la somme des groupes diffère de ce total (ou, pour les coups, le nombre de parties), la requête échoue (`Integrity`) au lieu de répondre.
- `order by` ne s'applique pas aux groupes.

### 3.6 bis Certitude d'une réponse (S3.7b)

Décision de l'utilisateur (5 décembre 2026) : « quand la requête ne renvoie rien, c'est qu'il n'y a rien dans la base ». Chaque réponse porte donc un **certificat** qui dit ce qu'elle prouve.

| Champ | Sens |
|---|---|
| `domain` | versions actives de la base |
| `candidates`, `excluded`, `excluded_by` | versions examinées exactement, et versions **écartées par les index** nommés, prouvées sans correspondance. `domain = candidates + excluded` |
| `unknown`, `unknown_how` | versions où le filtre vaut **inconnu** sur toute la base : aucune ligne vraie, au moins une inconnue (donnée absente, partie coupée, mention non attribuée). Elles pourraient correspondre. `null` si ce n'est pas compté, avec la raison |
| `unknown_versions` | leur liste, sur demande (`--unknown`), 500 au plus |
| `sample` | `checked` : versions écartées par les index, tirées au hasard et réévaluées sans index (32 au plus) ; `confirmed` : versions retenues par un index exact sans être relues, rejouées ici (32 au plus) ; la graine (`--seed` rejoue le même tirage) |
| `not_searched` | ce qu'aucune requête ne voit ou que celle-ci ne regarde pas : versions inactives, enregistrements rejetés, non publiés ou purgés, variantes (hors `in variations`), commentaires |
| `empty` | `true` : la requête entière n'a aucune ligne ; `false` : elle en a ; `null` : cette page ne le dit pas (curseur, page pleine, budget) |
| `certified` | présent avec `verify full` ou `--certify` (§ci-dessous) |
| `verification` | le contrôle appliqué (K22) : `none`, `sample` ou `full` (§ci-dessous) |
| `verdict` | lecture en clair, par exemple « empty, certain » quand `empty` est vrai et `unknown` vaut 0 |
| `certainty` | le verdict en un mot, pour les programmes (K14) : `certain` (la réponse vaut pour toute la base, aucune version inconnue), `uncertain` (`unknown` versions manquent de données et pourraient correspondre), `not_counted` (inconnues non comptées : `--certify` les compte), `partial` (cette page seule ne tranche pas) |

**Lire un zéro.** Un `0` (ou une réponse sans ligne) avec `certainty` = `certain` signifie : **aucune partie active de la base ne correspond**. Avec `uncertain`, aucune ne correspond parmi celles dont les données suffisent ; `unknown` parties pourraient correspondre, et `--unknown` les liste. Exemple en Python :

```python
page = db.query('count games where player = "Inconnu, X."')
if page["count"] == 0 and page["certificate"]["certainty"] == "certain":
    print("aucune partie dans la base")
```

**Compter les inconnus sans parcourir la base.** Un prédicat ne vaut « inconnu » que sur une version où manque une donnée qu'il lit. L'index I08 (`docs/FORMAT.md` §5.7) note ces absences.
- Pour un prédicat seul sur un champ (nom d'un camp, date, résultat, Elo d'un camp, étiquette indexée), ou sa négation, les versions inconnues sont **exactement** celles où le champ manque : on les lit dans I08.
- Un nom de l'un ou l'autre camp (`player = …`, `player ~ …`) se traite de même (K12) : il est inconnu là où un nom manque, sauf si l'autre camp correspond. Une telle version est alors candidate d'I03 ; seules ces candidates sont évaluées, les autres versions où un nom manque sont comptées inconnues sans être lues. L'échantillon ci-dessous vérifie qu'I03 n'a écarté aucune version qui correspond.
- Sinon, on évalue exactement un sur-ensemble, borné par la logique de Kleene : `not x` est inconnu là où `x` l'est ; `x or y` là où l'un l'est ; `x and y` là où l'un l'est et dans l'ensemble possible (vrai ou inconnu) de chaque conjoint.
- Un joueur curé seul (`player id …`, `white id …`, ou sa négation) est inconnu partout où ce camp n'a aucun nom attribué (K14). Les inconnues sont donc comptées depuis la curation : toutes les versions actives sans attribution sur ce camp, plus celles, peu nombreuses, qui en ont une et restent indécises après évaluation.
- I08 ne borne ni un joueur curé combiné à d'autres prédicats ni les étiquettes hors I05. Une requête qui les utilise compte ses inconnus si elle parcourt tout le domaine. **Une réponse vide les compte toujours** (K14) : si les index n'y suffisent pas, toutes les versions du domaine sont évaluées sans index, ce qui prend le temps d'un parcours complet ; si cette évaluation trouvait une ligne, la requête échouerait en `integrity`. Seule une page non vide qui s'arrête tôt peut donc rendre `unknown` = `null` (`certainty` = `not_counted`) ; `--certify` les compte alors. Sous un budget de versions (`--budget`), ce parcours n'est pas fait.

**Contrôles qui échouent bruyamment.** Une erreur `integrity` arrête la requête, jamais une réponse fausse :
- **échantillon systématique** : une version écartée par un index ne doit pas correspondre ; hors du sur-ensemble d'I08, elle ne doit pas être inconnue ;
- **échantillon des index exacts** (K01, K18) : quand le filtre n'a que des positions exactes (`position = fen …`, lues dans I01), des étiquettes indexées (`event`, `site`, `round`… avec `=` ou `~`, lues dans I05) et des conjoints que les faits décident (résultat, Elo, date, demi-coups), les candidats ne sont ni relus ni rejoués. Pour une étiquette, chaque entrée de I05 est une valeur qui satisfait la condition : `=` compare la valeur normalisée, qui est la clé de l'entrée ; `~` cherche dans sa forme repliée, et replier la valeur normalisée donne la même forme que replier la valeur d'origine. La clé de position est l'identité canonique d'une position, et I01 contient chaque position de chaque ligne principale : la réponse est exacte. 32 de ces versions au plus sont rejouées en entier et doivent donner les mêmes lignes ;
- **`--certify`** (sur demande) : la requête entière est refaite par l'interpréteur de référence, sans index, et comparée ligne à ligne, inconnus compris. Elle coûte un parcours complet (environ 100 s sur PGN Mentor).

**Niveau de vérification (K22).** Décision de l'utilisateur (9 décembre 2026) : le contrôle se règle, le décompte des inconnues reste toujours fait et le niveau est dit dans chaque réponse (`verification`). Il se choisit dans la requête (`… verify none`), ce qui l'emporte, ou en option de chaque connecteur : `--verify` en ligne de commande, `"verify"` en HTTP et dans l'ABI C, `verify=` en Python, `verify:` en TypeScript.

| Niveau | Ce qui est rejoué sur les enregistrements | Coût |
|---|---|---|
| `sample` (défaut) | les deux échantillons ci-dessus, et 32 versions décidées sur les colonnes (K20, K21) | quelques dizaines de millisecondes |
| `none` | rien : la réponse repose sur les index et les colonnes seuls. `verdict` le dit (`not verified`) | — |
| `full` | la requête entière, par l'interpréteur de référence (`--certify` est un synonyme) | un parcours complet |

`none` ne change ni la réponse ni `unknown`, ni donc `certainty` : un zéro `certain` reste un zéro sur toute la base, mais sans contre-épreuve. Les versions du tirage sont relues en parallèle (K24). Sur un million de parties, en processus Python ouvert, le gain de `none` est de 8 à 13 ms : `count games where date certain in 2013.02..2013.04 and elo.black < 1400` 27 ms au lieu de 39 ms (BANCS-RESULTATS §17 et §19).

### 3.7 Chemins et transpositions (G06, FIN05)

`paths from fen "A" to fen "B" within k [where …]` considère chaque occurrence de A dans une version active qui satisfait le filtre de partie.
- **Chemin retenu.** Le chemin va jusqu'à la **première** arrivée en B, dans les `k` demi-coups qui suivent et dans la même version. Si A revient avant B, ce chemin est abandonné : l'occurrence suivante de A donne le chemin le plus court. Ainsi, un chemin ne repasse jamais par son ancre, et le prolongement d'un chemin par un retour en A n'est pas compté.
- **Regroupement.** Les chemins sont regroupés par leurs coups. Chaque chemin distinct indique son nombre d'occurrences et de parties.
- **Ordre.** Occurrences décroissantes, puis longueur, puis coups.
- **Transposition.** `transposition` vaut vrai si **au moins deux chemins distincts** relient A à B. La répétition d'un même chemin dans une partie n'en est pas une.
- **Refus.** A = B est refusé : c'est une répétition, non une transposition. `within` va de 1 à 40.
- **Pages.** Le curseur est un rang dans cet ordre, valable sur la génération épinglée.
- **Portée.** Ligne principale, versions actives, règles classiques.

## 4. Exécution (QL02, QL08)

- **Interpréteur de référence** (`--reference`) : il examine toutes les versions actives et évalue le filtre exactement, sans aucun index.
- **Plan** (`vql/plan.rs`). Les feuilles indexées donnent des ensembles de versions candidates :

  | Index | Prédicats |
  |---|---|
  | I01 (positions) | `position`, `line` (avec le demi-coup imposé) ; les deux positions de `paths` |
  | I06 (variantes) | `position` avec `in variations` ; réunion avec I01 pour `in all` |
  | I07 (signatures) | `pattern`, `material`, `structure` : parcours des signatures de pions et de matériel de toutes les trajectoires ; chaque état de la ligne principale est testé sur ce que la signature enregistre (pions par case, nombre de pièces par type). C'est une condition nécessaire, donc sans faux négatif ; la vérification exacte suit. Trait, roques et prise en passant n'y figurent pas : ils sont vérifiés sur les candidats |
  | I01 (noms) | `reaches opening`, `classification` : réunion des occurrences des positions nommées qui conviennent |
  | I02 (coups) | `move`, `contains moves` : intersection des listes décalées (G04), avec ce que la SAN fixe sans la position : pièce, case d'arrivée (pour un roque, la case du roi), promotion ; les deux couleurs |
  | I03 (joueurs) | `white`, `black`, `player` : `=` par clé, `~` par le dictionnaire des noms, `id` par les attributions curées |
  | I04 (dates) | `date` : plage sur le premier jour, puis le dernier jour vérifié |
  | I05 (métadonnées) | `result`, `elo` (sauf `!=`), étiquettes `event`, `site`, `round`, `eco`, `opening`, `Variation`, `TimeControl`, `Annotator`, `Termination` |

  Règles de combinaison :
  - `and` intersecte ses enfants indexés, lus par taille estimée croissante. Un enfant estimé plus de 32 fois plus gros que l'ensemble déjà obtenu n'est pas lu : il sera vérifié sur les candidats.
  - `or` réunit ses enfants, mais seulement s'ils sont tous indexés.
  - `not` n'est jamais indexé.

  Les estimations viennent des index de blocs, sans lire un seul bloc. Le filtre entier est ensuite **réévalué exactement** sur chaque candidat : un index ne sert qu'à réduire les candidats, il ne décide jamais seul. Sans index utilisable, le plan est le parcours.

  Couverture : les index I03 à I05 ne sont utilisés que si le manifeste les déclare complets (FORMAT §5.7). Pour une base plus ancienne, `gpv base reindex DIR` les construit.
- **`explain`.** Montre la stratégie, sa raison, les ancres considérées (occurrences lues : l'estimation), les prédicats vérifiés, et les mesures (candidats, versions examinées, trajectoires rejouées, lignes trouvées). Les estimations et les mesures sont distinctes.

## 5. Matrice fonction → syntaxe → test (FIN13)

Tests : `crates/gpv-core/tests/vql.rs` et `crates/gpv-core/src/vql/parse.rs` (P).

| Code | Test |
|---|---|
| T1 | `vql_answers_and_plans_agree_with_the_reference` |
| T2 | `pages_cursors_budgets_and_generations` |
| T3 | `indexes_are_used_only_when_complete_and_rebuilt_by_reindex` |
| T4 | `a_purge_keeps_the_indexes_exact` |
| T5 | `players_by_curated_entity` |
| T6 | `moves_continuations_transpositions_and_repetitions` |
| T7 | `named_openings_structures_and_full_patterns` |
| T8 | `analysis_variations_are_a_separate_domain` (AT49) |
| T9 | `provenance_duplicates_and_links` (Q29, Q39) |

| Fonction | Syntaxe | Test |
|---|---|---|
| Q01 position exacte | `position = fen "…"` ; `occurrences where position = …` | T1 |
| Q09 positions des variantes (G10) | `in variations`, `in all` ; `origin`, `variation` dans les lignes | T8 |
| Q34 agrégats de base | `gpv explore` (EXP01, `docs/EXPLORER.md`) ; `count` | `tests/explorer.rs`, oracle EXPLORER §5 |
| Q04 coup | `move "…"` (partie) ; `moves where move "…"` (lignes) | T6 |
| Q05 transition (P, m) | `moves where position = fen "…" and move "…"` ; tous les coups depuis P : `moves where position = fen "…"` | T6, oracle §6.2 |
| Q06 suite contiguë | `contains moves "…"` ; depuis le début : `line "…"` | T1, T6 |
| Q06 suite ordonnée, avec écarts | `contains moves "…" then "…"` | T1 |
| Q06 même position, autre ordre de coups | `reaches line "…"` | T1 |
| Q11 structure de pions exacte | `reaches pawns { white …; black … }`, `reaches pawns fen "…"` | T1 |
| Continuation (G05, FIN05) | `continue k`, `continue up to k`, `continue 0` | T6 |
| Q02 position partielle (FIN06) | `reaches pattern { … }` : trait, roques, en passant, cases interdites, comptes | T7, signature (test unitaire), oracle §6.3 |
| Q12 matériel | `reaches material "…"`, `count … ` dans un motif | T7, oracle §6.3 |
| Q08 ouverture nommée | `reaches opening`, `classification` | T7, oracle §6.3 |
| Q11 structure de pions | `structure "…" [for white \| for black]` | T7, oracle §6.3 |
| Q10 transposition | `paths from fen … to fen … within k` | T6, oracle §6.2 |
| Q16 répétition observée | `repetition >= n` | T6 |
| Q12 matériel | `reaches material "…"` | T1 |
| Q19 joueur | `player = / ~ "…"` ; entité curée : `player id N [with links]` | T1, T5 |
| Q20 adversaire | `white … and black …` | T1 |
| Q21 couleur | `white` / `black` | T1 |
| Q22 date | `date certain/possible in …` ; `date is unknown` | T1 |
| Q23 événement | `event = / ~ "…"`, `tag "…" = …` | T1 |
| Q26 résultat | `result = "1-0"` | T1 |
| Q29 provenance | `source = / ~ "…"`, `source id N` | T9 |
| Q39 doublons de trajectoire et liens de curation | `shares moves`, `linked` ; joueurs liés : `player id N with links` | T9, T5 |
| Q25 Elo (SHOULD) | `elo.white >= 2800` | T1 |
| Motif de pièces (FIN06, partiel) | `reaches pattern { … }` | T1, oracle §6 |
| Kleene, `is unknown`, `not` | §3.2 | T1 |
| `count`, `explain`, `order by`, `limit`, curseur, budget, génération | §3.6, §4 | T1, T2 |
| Versions actives seulement | §3.1 | T2 (partie retirée) |
| Index I03–I05 : couverture, reindex, compaction | §4 | T3 |
| Index exacts après une purge | §4 | T4 |
| Parties et occurrences comptées à part | §3.1 | T6 |
| Erreurs de syntaxe et de sens | §2 | P, T1 |
| Forme JSON = forme texte | §1 | P, T1 (chaque requête) |

Absent de la version 0.1 :
- tactiques nommées (Q14) et finales types (Q13) : l'étude CQL (S3.7, `docs/CQL-ETUDE.md`) propose de les faire entrer par des prédicats géométriques (attaques, clouages, rayons, échec et mat, transformations) puis des bibliothèques nommées ; conclusion validée ; à faire après G3 (décision du 5 décembre 2026) ;
- positions des variantes d'analyse (Q09) : livrées en S3.5 (§3.1 bis) ;
- suites non contiguës (Q07) : hors V0.

## 6. Mesures sur PGN Mentor (4 806 528 parties, génération 25, machine de développement)

Requête de référence (topo §3.1), avec le nom tel que PGN Mentor l'écrit :

```text
games where white ~ "carlsen" and date certain in 2015..2020
  and reaches pattern { white N on d5; black P on {d6, e6} }
  and line "e4 c5 Nf3 d6"
```

| Exécution | Candidats | Résultat | Temps |
|---|---|---|---|
| Plan (I01 sur `line`, 327 451 occurrences) | 327 444 versions | 90 parties | 6,1 s |
| Interpréteur de référence (parcours) | 4 806 528 versions | 90 parties | 76 s |
| Oracle chess.js 1.4.0 (`tools/oracle/vql_reference.mjs`, aucun code commun) | 4 806 573 enregistrements | 90 parties | 46 s |

Les trois ensembles sont **identiques ligne à ligne** (Blancs, Noirs, date, tournoi). Les sorties brutes sont dans `work/s3/` (hors Git).

Autres mesures :
- `count games where white ~ "carlsen"` : 9 333 parties, en 76 s par parcours. Il n'existe pas encore d'index de noms (I03) : c'est l'objet de S3.2.
- Cache de blocs par segment (8 blocs, ajouté à S3.1) : le même parcours dépassait 10 minutes sans ce cache, car chaque lecture redécompressait son bloc.

### 6.1 Index I03–I05 (S3.2)

Réindexation de la base existante (`gpv base reindex`) :

| Mesure | Valeur |
|---|---|
| Versions | 4 806 528 |
| Durée | 212 s |
| Générations publiées | 10 (lots de 500 000) |
| Coût disque | +204 Mo, soit environ 42 octets par partie |

Comptes exacts, plan contre interpréteur de référence (`work/s3/s32-bench.sh`) :

| Requête | Index | Résultat | Plan | Référence |
|---|---|---|---|---|
| `white ~ "carlsen"` | I03 | 9 333 | 1,7 s | 86 s |
| `player = "Carlsen,M"` | I03 | 17 985 | 1,4 s | 81 s |
| `white = "Carlsen,M" and black = "Anand,V"` | I03 | 222 | 0,09 s | 83 s |
| `date certain in 2015..2020 and result = "1-0"` | I04 I05 | 331 179 | 7,8 s | 87 s |
| `date possible in 1990.06` | I04 | 45 556 | 1,0 s | 84 s |
| `elo.white >= 2800` | I05 | 21 732 | 1,8 s | 83 s |
| `event ~ "olympiad" and black ~ "kasparov"` | I03 | 11 | 1,3 s | 23 s |
| `(white ~ "carlsen" or black ~ "carlsen") and date possible in 2019` | I03 I04 | 707 | 1,7 s | 88 s |
| `eco = "B90" and elo.black > 2700` | I05 | 4 515 | 0,7 s | 20 s |
| requête de référence (§6) | I01 I03 | 90 | 1,3 s (6,1 s avec I01 seul) | 84 s |

Les dix comptes sont **identiques** entre le plan et la référence. Le reste du temps se passe surtout à vérifier les candidats un par un (environ 20 µs par version) et, pour `~`, à parcourir le dictionnaire des noms.

**Limites connues.**
- Une page parcourt encore tous les candidats, pour établir `matched` et le curseur : `white ~ "carlsen" limit 20` prend 1,7 s, comme le compte. *Levée en S3.3 (arrêt anticipé, §3.6).*
- `plies` est indexé depuis S4 (`ix_plies`, sauf `!=`).
- **Comptages sur fiches (S4).** Un `count` dont le filtre ne combine (`and`, `or`, `not`) que `result`, `date`, `elo.white`, `elo.black` et `plies` est décidé sur les fiches pré-calculées `ix_fact` (FORMAT §5.7), sans lire les versions. Le résultat et le certificat sont les mêmes que ceux de l'interpréteur de référence, y compris le nombre de versions inconnues. Si des totaux agrégés sont construits (`gpv base aggregate`, ou automatiquement après un import) et que les champs du filtre appartiennent à un même regroupement, le comptage est lu dans ces totaux, mis à jour exactement des changements intervenus depuis. `explain` signale le chemin suivi dans `reason`.
- **Filtres décidés sur les colonnes (K20).** Un filtre qui ne combine que `result`, `date`, `elo.white`, `elo.black`, `plies`, les noms (`white`, `black`, `player`) et les étiquettes indexées (`event`, `site`, `round`, `eco`, `opening`, `variation`, `timecontrol`, `annotator`, `termination`), en `=` comme en `~`, est évalué sur les tables en colonnes (FORMAT §5.7) : un bloc de 4 096 parties dont les bornes excluent le filtre n'est pas lu, et un nom ou une étiquette est comparé une fois par valeur distincte du bloc. Un `count` est alors décidé sans lire les versions ; 32 versions décidées sont relues et rejouées, et un écart fait échouer la requête. Une page ne lit que les versions où le filtre est vrai ou inconnu. Sur un million de parties : `count games where date certain in 2013.02..2013.04 and elo.black < 1400` 0,06 s au lieu de 0,41 s ; `games where event ~ "blitz" and date possible in 2013.03 limit 20` 0,16 s au lieu de 1,04 s ; `count games where event ~ "blitz" and elo.white >= 2000` 0,21 s au lieu de 2,7 s. Quand les index restreignent fortement un filtre exact (un joueur rare, par exemple), leur chemin reste choisi. `explain` le dit dans `reason` (`column tables (K20)`).
- **Classement et matériel décidés sur les colonnes (K23).** `classification …` et `reaches material …` sont aussi décidés sur les colonnes. Le classement de chaque partie et les matériels qu'elle atteint sont calculés une fois, à l'import ou par `reindex`, avec la bibliothèque d'ouvertures compilée ; un nom est comparé une fois par ligne de la bibliothèque et par requête. Une partie coupée reste « inconnu » pour le classement comme pour un matériel qu'elle n'atteint pas. Sur un million de parties : `count games where classification eco = "C60"` 0,14 s au lieu de 4,0 s ; `games where elo.white >= 2000 and elo.black >= 2000 and reaches material "KRPkr" limit 20` 0,16 s au lieu de 2,6 s (BANCS-RESULTATS §18).
- **Coups décidés sur les colonnes (K21).** `move`, `contains moves` et `line` sont aussi décidés sur les colonnes, seuls ou combinés aux filtres ci-dessus : chaque coup écrit est comparé une fois par coup distinct du bloc, puis la séquence est cherchée dans les codes de chaque partie, sans rejouer l'échiquier. L'écriture tolérée est la même (`Nf3`, `Ng1f3`, `g1f3`, `0-0`…), et une écriture ambiguë ne désigne aucun coup, comme sur l'échiquier. Sur un million de parties : `count games where contains moves "Nf3 Nc6 Bb5 a6"` 0,27 s au lieu de 4,0 s ; `count games where elo.white >= 1600 and result = "1-0" and line "e4 e5"` 0,23 s au lieu de 4,6 s ; une séquence rare 0,27 s au lieu de 1,3 s.
- **Lecture groupée des fiches (K13).** Quand toutes les candidates sont examinées (un `count`, une page sans arrêt anticipé), leurs fiches `ix_fact` sont lues en une passe triée : chaque bloc d'index est décompressé une seule fois pour toutes les versions qu'il porte, et les segments sont lus en parallèle, un fil par cœur au plus. Les jonctions trajectoire → versions d'I01 sont lues de la même façon. Les réponses sont celles de la lecture une à une.
- `!=` sur un classement ou sur `plies`, les motifs et le matériel ne sont pas indexés : ils sont vérifiés sur les candidats, ou par parcours s'ils sont seuls. `contains moves` l'est depuis S3.3 (I02).

### 6.2 Coups, transitions, transpositions (S3.3)

Réindexation I02 de la base (génération 35 → 49) : 4 133 274 trajectoires en 107 s, 14 générations, **+1,06 Go** (environ 256 octets par trajectoire, soit 13 octets par demi-coup avant compression). C'est l'index le plus lourd après I01 ; sa taille est le prix de `move` et `contains moves` sans parcours.

Comptes exacts, plan contre interpréteur de référence (`work/s3/bench-s33.sh`). Ici, P désigne la position après 1. d4 Nf6 2. c4 e6.

| Requête | Index | Résultat | Plan | Référence |
|---|---|---|---|---|
| `games where move "Bb4" and contains moves "Nc3 Bb4 Qc2"` | I02 | 53 814 | 8,3 s | 328 s |
| `games where contains moves "e4 c5 Nf3 d6 d4 cxd4 Nxd4 Nf6 Nc3 a6"` | I02 | 145 402 | 8,5 s | 277 s |
| `count moves where position = P` | I01 | 372 742 lignes | 17,4 s | 197 s |
| `count moves where position = P and move "Nc3"` | I01 I02 | 187 492 | 20,1 s | 194 s |
| `games where repetition >= 3 and white = "Carlsen,M"` | I03 | 895 | 1,0 s | 231 s |
| `count paths from fen START to P within 4` | I01 | 4 chemins, 372 743 parties, transposition | 21,8 s | 210 s |
| `moves where position = P continue 3 limit 5` | I01 | page de 5 | **0,39 s** | 4,5 s |

Les sept réponses sont **identiques**, page comprise.

**Oracle indépendant.** `tools/oracle/vql_moves.mjs` découpe lui-même les PGN et rejoue les coups avec chess.js 1.4.0, sans aucun code commun avec gpv. Il a été lancé sur l'échantillon de cinq joueurs (`work/corpus/pgnmentor`, 9 897 parties, importé dans une base à part).
- Chemins de START à P : ses résultats sont identiques à ceux de gpv (946, 5 et 5 occurrences).
- Coups depuis P : identiques aussi, soit 956 lignes et 5 coups (Nf3 538, Nc3 366, g3 48, Bf4 2, Bg5 2).

L'oracle s'arrête au 60ᵉ demi-coup. Une occurrence plus tardive lui échapperait : il faudrait atteindre P après de longues manœuvres de pièces, sans aucun autre coup de pion. L'égalité exacte des comptes montre qu'il n'y en a pas dans cet échantillon.

**Limites connues.**
- Une sélection massive passe par l'ensemble des candidats. Par exemple, `Nc3` dans I02, c'est plusieurs millions de lignes. Une conjonction ne l'écarte que si son estimation dépasse 32 fois celle de l'ensemble courant. Ici, `position = P and move "Nc3"` est un peu plus lent que `position = P` seul.
- La vérification exacte rejoue chaque candidat. C'est elle qui fixe le coût des grands comptes : 17 à 22 s pour environ 370 000 parties.

### 6.3 Motifs, matériel, noms (S3.4)

Réindexation I07 de la base (génération 49 → 65) : 4 133 317 trajectoires en 43 s, **+291 Mo**, soit environ 70 octets par trajectoire.

Comptes exacts, plan contre interpréteur de référence (`work/s34/bench-s34.sh`, génération 65) :

| Requête | Index | Résultat | Plan | Référence |
|---|---|---|---|---|
| `reaches structure "Carlsbad"` | I07 | 151 206 | 13,2 s | 96,5 s |
| `structure "isolated queen pawn" for white` | I07 | 706 654 | 29,5 s | 103,9 s |
| `reaches material "KRPkr"` | I07 | 34 427 | 11,0 s | 90,5 s |
| `reaches pattern { white N on d5; black P on {d6, e6} }` | I07 | 633 586 | 83,4 s | 98,5 s |
| `reaches pattern { count … }` (sans dames, deux tours chacun, au plus 4 pions blancs) | I07 | 471 736 | 25,6 s | 99,4 s |
| `reaches opening ~ "najdorf"` | I01 | 157 434 | 10,0 s | 207,9 s |
| `classification = "Sicilian Defense: Najdorf Variation, English Attack"` | I01 | 33 855 | **3,0 s** | 215,8 s |
| `structure "Maroczy bind" for white and date certain in 2000..2020` | I07 I04 | 114 411 | 15,9 s | 102,9 s |
| `games where structure "hedgehog" for black limit 10` | I07 | page de 10 | 5,8 s | 4,6 s |

Les neuf réponses sont **identiques**, page comprise.

**Oracle indépendant.** `tools/oracle/vql_names.mjs` rejoue l'échantillon de cinq joueurs (9 897 parties) avec chess.js 1.4.0. Il n'a aucun code commun avec gpv :
- les structures y sont recopiées à la main depuis §3.8 ;
- les noms d'ouverture sont relus dans les mêmes fichiers TSV, puis rejoués par chess.js ;
- les huit comptes suivants sont **identiques** entre l'oracle, le plan et la référence : Carlsbad pour les Blancs (249) et pour les Noirs (123), pion dame isolé pour les Blancs (1 663) et pour les Noirs (1 862), `KRPkr` (113), Najdorf atteinte (190), classée Najdorf (173), classée B90–B99 (183).

**Limites connues.**
- **La signature ignore la place des pièces.** Elle ne connaît que les pions, case par case, et le nombre de pièces. Un motif qui place surtout des pièces, comme un cavalier en d5, est donc peu filtré : 83 s contre 98 s.
- **La vérification rejoue chaque candidat.** C'est le cas même quand la signature suffit à trancher, comme pour une structure de pions seuls ou un matériel exact. La sauter dans ces cas diviserait encore les temps ; ce sera une optimisation ultérieure.
- **Une page lit toute la table des signatures** (environ 5 s) avant de s'arrêter. Pour un motif fréquent, le parcours de référence trouve ses dix lignes plus vite.

### 6.4 Certificat (S3.7b)

Réindexation I08 de PGN Mentor : 4 806 573 versions en 149 s (génération 77) ; comptes des enregistrements non publiés : 3 s (génération 78). Temps de `gpv query` avec certificat, scripts `work/s37b` :

| Requête | Lignes | Écartées (index) | Inconnues | Temps | `--certify` |
|---|---|---|---|---|---|
| `white = "Nobody, Z."` | 0 | 4 806 573 (I03) | 8 (aucune mention des Blancs) | 0,1 s | 101 s, certifiée |
| `white = "Kasparov, G" and black = "Carlsen, M"` | 0 | 4 806 573 (I03) | 1 | 0,1 s | — |
| `white ~ "carlsen" and date certain in 2030..2031` | 0 | 4 806 573 (I04) | 1 | 1,4 s | — |
| `reaches material "KQQQkq"` | 0 | 4 806 573 (I07) | 45 (parties coupées) | 5,4 s | 100 s, certifiée |
| `count … date certain in 1990..1991` | 100 338 | 4 706 235 (I04) | 368 | 2,5 s | — |
| `count … elo.white >= 2700` | 196 342 | 4 610 231 (I05) | 653 847 (sans Elo blanc) | 13,4 s | 137 s, certifiée |
| `count … result = "1-0" and elo.black >= 2800` | 4 639 | 4 785 664 (I05) | 305 727 | 16,8 s | — |
| `count … reaches structure "Carlsbad"` | 151 206 | 4 655 367 (I07) | 43 | 12,8 s | — |
| `count … reaches pattern { white N on d5; black P on {d6, e6} }` | 633 586 | 1 036 670 (I07) | 40 | 78,1 s | — |
| `classification = "…English Attack" limit 10` | page de 10 | 4 762 119 (I01) | 45 | 0,4 s | — |
| `move "Qxh7#" and date certain in 1850..1851` | 35 | 4 805 814 (I04) | 5 | 1,0 s | — |

- Chaque requête indexée a réévalué 32 versions écartées sans index, et les trois `--certify` ont confirmé lignes et inconnus.
- Les requêtes du §6.3 gardent leur temps : le certificat ajoute la lecture d'I08 et l'échantillon.
- **Ce que disent les inconnus.** Les quatre recherches vides ne sont « certaines » qu'au sens des données connues : 8 parties n'ont pas de nom pour les Blancs, 45 sont coupées. Le certificat le dit au lieu de répondre « rien ».
- **Limite.** Une conjonction dont un conjoint manque souvent (Elo, résultat) réévalue beaucoup de versions : 305 727 pour la dernière requête à deux conjoints. Une algèbre exacte d'ensembles sur I08 et I05 l'éviterait ; ce sera une optimisation ultérieure.
