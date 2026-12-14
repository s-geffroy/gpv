# Ce que GP-V vérifie, et ce qu'il ne vérifie pas (CH03, CH06)

Un contrôle de GP-V dit ce qu'il a établi, rien de plus. Ce document sépare les niveaux de validité (CH06) et les notions de fin de partie (CH03), et dit pour chacun ce qui est vérifié, comment, et où s'arrête la vérification.

## 1. Niveaux de validité (CH06)

| Niveau | Question | Vérifié par GP-V | Résultat d'un échec |
|---|---|---|---|
| Syntaxe | L'enregistrement se lit-il comme du PGN ? | Lexer et découpage (`pgn/lexer.rs`, `pgn/reader.rs`) : en-têtes, commentaires, variantes équilibrées, limites de taille | Diagnostic (`BadTag`, `UnexpectedBytes`, `DuplicateTag`, `TrailingTokens`, `MissingTermination`) ; rejet en quarantaine si la structure est cassée (`Structure`) ou une limite dépassée (`Limit`) |
| Structure de la position initiale | La FEN décrit-elle une position possible ? | `fen.rs` lit 8 rangées de 8 cases. Les droits de roque ne sont gardés que si le roi et la tour sont en place, et la prise en passant seulement si elle est structurellement possible. Ensuite, le plateau de cozy-chess exige : un roi par camp, au plus 16 pièces et 8 pions par camp, aucun pion sur la 1re ni sur la 8e rangée, le camp qui n'a pas le trait pas en échec, au plus deux pièces qui donnent échec. Ces règles ne prouvent **pas** que la position est atteignable depuis la position initiale | Correction signalée (`FenNote`), FEN brute conservée ; rejet (`InvalidSetUp`) si la FEN est inutilisable |
| Légalité des coups | Chaque coup est-il légal dans sa position ? | Rejeu complet (`san.rs`, cozy-chess), SAN stricte ou tolérante ; les corrections de graphie sont journalisées (`NoncanonicalSan`) | Rejet (`IllegalMove`) ou, en mode partiel, trajectoire coupée au premier coup illégal (`PartialTrajectory`, version marquée `partial`) ; une variante d'analyse fautive est coupée et signalée (`VariationMove`) |
| Complétude | La partie est-elle entière ? | Marqueur de fin présent ; trajectoire partielle ou non ; variantes coupées | `MissingTermination`, `partial`, `cut` ; la version reste publiée et marquée |
| Résultat déclaré | Que dit le document de l'issue ? | Étiquette `Result`, marqueur de fin, `Termination`, typés sans invention (`meta.rs`) ; graphies non standard mappées avec diagnostic | `ResultMismatch` si l'étiquette et le marqueur diffèrent ; aucun des deux n'est corrigé |
| Conformité historique | La partie a-t-elle eu lieu, ainsi, entre ces joueurs, à cette date ? | **Non vérifié.** GP-V ne le peut pas : rien dans l'enregistrement ne le prouve | — |

**Ce qu'une partie « valide » veut dire dans GP-V** : lisible, partant d'une position possible, faite de coups légaux, et dont le document déclare un résultat. Cela ne prouve **ni que la partie a été jouée**, ni qu'elle l'a été ainsi, ni que le résultat déclaré est celui de la rencontre, ni que la rencontre a fini selon les règles. GP-V ne prétend jamais avoir vérifié une partie réelle. Une erreur de transcription qui reste légale (un coup légal mais faux) est indétectable par ces contrôles. Seules la comparaison des sources (liens CUR02) et la curation (CUR04) peuvent la corriger.

## 2. Fin de partie : quatre notions qui ne sont pas synonymes (CH03)

Le module `facts.rs` (`end_facts`) établit ce que l'enregistrement montre. Pour la ligne principale (le préfixe légal si la partie est partielle), il donne les informations suivantes.

| Notion | Définition | Ce que GP-V établit | Indéterminé quand |
|---|---|---|---|
| **Légalité locale** | Chaque coup est légal dans sa position | Oui, au rejeu (§1) | Jamais : c'est vérifié ou la trajectoire est coupée |
| **Position finale** | Mat ou pat dans la dernière position | `Checkmate`, `Stalemate` (FIDE 5.1.1, 5.2.1), exacts | — |
| | Matériel insuffisant dans toute suite | `DeadMaterial` pour roi contre roi, et roi plus une pièce mineure contre roi | Les autres positions mortes (5.2.2) ne sont pas décidées : `Open` ne veut pas dire « pas morte » |
| **Répétition observée** | Nombre maximal d'occurrences d'une même position dans la trajectoire, identité CH02 (même trait, mêmes roques, même prise en passant possible : FIDE 9.2.3) | `repetition_observed` (nombre, demi-coup), `threefold` (9.2), `fivefold` (9.6.1) | La partie part d'une FEN : l'historique d'avant est inconnu, le nombre est une borne basse, `threefold` vaut `Indeterminate` sauf s'il est déjà atteint |
| **Compteur des 50 coups** | Demi-coups sans prise ni coup de pion | `halfmove_clock` de la position finale, compté par `facts` depuis le compteur de la FEN initiale (100 : 9.3 ; 150 : 9.6.2). Le générateur de coups plafonne son propre compteur à 100 : une FEN qui en porte plus est acceptée, avec la valeur d'origine notée (`HalfmoveClockCapped`), au lieu d'être refusée comme avant cette tranche | La FEN n'avait pas de compteurs et ils ont été mis par défaut (`CountersDefaulted`) |
| **Réclamation de nulle** | Un joueur a réclamé, l'arbitre a constaté | **Jamais établie** : l'enregistrement ne dit pas qui a réclamé, ni quand (9.2, 9.3 : la réclamation se fait auprès de l'arbitre) | Toujours |
| **Fin documentaire** | Ce que le document déclare : résultat, terminaison | `declared_result`, `Termination` typée (`meta.rs`) | L'étiquette est absente : `Unknown`, jamais inventée |

Ces notions sont rapportées côte à côte, sans que l'une corrige l'autre :
- un mat sur l'échiquier avec un résultat déclaré nul reste les deux à la fois ;
- une triple répétition observée ne fait pas d'une partie déclarée gagnée une partie nulle ;
- un résultat `1-0` dans une position ouverte peut être un abandon, une victoire au temps, une décision d'arbitre ou une erreur de saisie, et GP-V ne choisit pas.

**Ne jamais fabriquer un historique.** Une partie qui part d'une FEN n'a pas d'historique connu avant cette position. GP-V ne lui en suppose aucun. La FEN brute est conservée, ses corrections sont signalées, et les conclusions qui dépendent de l'historique sont indéterminées.

## 3. Limites des contrôles de fin

- **Temps** : GP-V ne simule ni l'horloge ni la chute du drapeau (FIDE 6). Les commandes `%clk` sont réservées au format (DQ10) et décodées à partir de G6, à titre documentaire.
- **Nulle par accord, abandon, forfait, arbitrage** : ces fins n'existent que dans le document (`Termination`, `Result`). Elles ne sont pas vérifiables sur l'échiquier.
- **Position morte** : seuls les cas de matériel cités au §2 sont décidés. Une position bloquée (pions emmêlés, fous de même couleur) n'est pas reconnue.
- **Règles de compétition** (Armageddon, départages, appariements) : hors du périmètre. La phase est un champ documentaire (DQ04).
- **Variantes d'analyse** : les faits du §2 portent sur la ligne principale seulement. Une variante n'est jamais une occurrence jouée (CH07).

## 4. Mesure sur PGN Mentor

`gpv meta` rapporte ces faits pour chaque fichier, à côté du résultat déclaré. Sur l'ensemble de PGN Mentor (4 806 528 parties lisibles) :

| Position finale | Résultat déclaré | Parties |
|---|---|---|
| Mat | conforme (`1-0` ou `0-1`) | 246 120 |
| Mat | **nul** (`1/2-1/2`) | **110** |
| Mat | `*` | 4 |
| Pat | nul | 10 851 |
| Pat | **décisif** | **34** |
| Matériel insuffisant | nul | 35 235 |
| Matériel insuffisant | **décisif** | **23** |
| Matériel insuffisant | `*` | 3 |
| Ouverte | décisif | 3 165 983 |
| Ouverte | nul | 1 347 698 |
| Ouverte | `*` ou absent | 467 |
| **Total** | | **4 806 528** |

- **Historique** : aucune partie ne part d'une FEN, donc toutes ont un historique complet.
- **Triple répétition observée** : 182 740 parties (3,8 %). Elle ne dit pas pourquoi la partie s'est arrêtée.
- **Contradictions** : 167 parties ont une position finale qui contredit le résultat déclaré (mat déclaré nul, pat ou matériel insuffisant déclaré décisif). Elles sont rapportées telles quelles. Ce peut être une erreur de saisie, un coup final manquant ou une décision hors échiquier, et GP-V ne tranche pas. Le résultat déclaré reste celui du document.

Comptes produits par `gpv meta` sur les 1 465 fichiers ; résultat brut local : `work/s1/facts-pgnmentor.txt`.

## 5. Où le voir

- `gpv meta FICHIER.pgn` : comptes par fichier (positions finales croisées avec le résultat déclaré, triple répétition, historiques incomplets).
- Bibliothèque : `gpv_core::facts::end_facts(&partie)`.
- Tests : `facts::tests` (mat avec résultat déclaré faux, répétition observée, départ par FEN, pat, matériel insuffisant).
