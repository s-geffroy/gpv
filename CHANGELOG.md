# Journal des versions

Format inspiré de [Keep a Changelog](https://keepachangelog.com/fr/1.1.0/). Les numéros suivent le [versionnage sémantique](https://semver.org/lang/fr/). Avant 1.0, une version mineure peut changer l'ABI C, le format de fichier ou l'API HTTP ; chaque changement de ce type est signalé ici.

## [Non publié] — 0.1.0

Première version. Rien n'est encore publié sur un registre (Docker, PyPI, npm, crates.io).

### Moteur

- **Base** : un répertoire, publié par générations atomiques (un écrivain, des lecteurs sans verrou). Les sources PGN sont gardées octet pour octet, et chaque partie est rejouée coup par coup à l'import. Le format est décrit dans `docs/FORMAT.md` (version 0.2).
- **Import** : PGN, PGN compressé en Zstandard (dumps Lichess), bases SCID `.si4` et `.si5`. L'import est idempotent : réimporter une source ne crée pas de doublon.
- **Index exacts** : une position est identifiée par son écriture complète, jamais par un hachage. Les parties sont aussi indexées par suite de coups, joueur, date, Elo, étiquette et classement d'ouverture, avec des tables en colonnes.
- **VQL**, langage de requête pour les échecs (`docs/VQL.md`) : positions, suites de coups, motifs, structures de pions, matériel, comptes groupés, explorateur d'ouvertures.
- **Certificat** sur chaque compte : parties inconnues, zéro certain ou non, contrôle par tirage réglable (`verify none|sample|full`).
- **Curation** journalisée : identités de joueurs, liens, corrections, avec un journal chaîné et rejouable.
- **Purge physique** des données personnelles (FIN24), en anonymisation ou en pseudonymisation, avec preuve d'effacement. L'Elo et l'horodatage peuvent être retirés sur demande.
- **Sauvegarde en ligne**, restauration vérifiée, récupération explicite d'une génération.
- **Paquets portables et deltas signés** (Ed25519).
- **Export** Parquet et Arrow des parties et des coups.

### Interfaces

- Bibliothèque C (`libgpv`, en-tête `gpv.h`, ABI 0.2).
- Module Python natif (`import gpv`) et client HTTP Python.
- Commande `gpv`. `gpv base import` remplit une base ; `gpv try-import` essaie des fichiers sans rien écrire. L'import travaille par lots de 512 Mio par défaut (`--batch-mib`), soit environ 1,3 Gio de mémoire au plus.
- Serveur HTTP/JSON (`gpv-server`, API 1.1.0, `openapi.json`) en image Docker, avec des jetons par portée. Toutes les erreurs sont en JSON, chaque réponse a son schéma, et la politique de versions et de dépréciation est dans `docs/HTTP.md` §3 bis.
- Client TypeScript (`gpv-client`).
- **Auto-découverte** : un programme qui ne connaît que l'adresse du serveur trouve les opérations (`GET /`), le langage avec ses exemples (`GET /v1/language`) et le contenu de la base (`GET /v1/content`). Aussi dans les clients, la commande (`gpv language`, `gpv base content`) et la bibliothèque C (`gpv_language`, `gpv_content`) ; `docs/HTTP.md` §2 bis.

### Mesures

Sur 1 259 487 parties Lichess de 2013 : 2,38 Go sur disque, sources comprises ; import à 1 509 parties/s sur un cœur ; VQL en moyenne 1,75 fois le temps de DuckDB sans contrôle, et 2,41 fois avec le contrôle par défaut (`docs/PERFORMANCE.md`).

### Testeurs : jetons personnels, lecteur qui suit l'écrivain (0.1.0-beta.1)

- **Jetons personnels** `api_SCOPE_token_NOM` : un par testeur, nommé dans le journal, retiré seul.
- **Un serveur en lecture seule suit les générations** que publie l'écrivain : il rouvre la base quand elle change.
- Accès extérieur en lecture : un second serveur en lecture seule sur la même base (`docs/HTTP.md` §2 quater).
- Version 0.1.0-beta.1, pour le premier kit fabriqué sur GitHub.

### Windows : cinq défauts trouvés par les tests GitHub

- `gpv base create` lisait `/dev/urandom` et échouait toujours sous Windows : l'identifiant de base vient maintenant de la source d'aléa du système, sur toutes les plateformes.
- La réserve d'espace disque n'était pas contrôlée sous Windows (espace inconnu) : elle l'est (`fs4`), et un disque plein refuse l'écriture avant d'écrire, comme sous Linux.
- `gpv base unpack` échouait sous Windows (accès refusé) : `CURRENT` restait ouvert pendant le renommage du dossier.
- Test de purge : il lisait le fichier `LOCK`, verrouillé par l'écrivain ouvert, ce que Windows refuse.

### Explorateur et interface des joueurs (API 1.2.0)

- **`POST /v1/explore`** : l'explorateur d'une position par HTTP, avec pour chaque coup la position qui suit (`fen_after`, aussi dans `gpv explore`).
- **Page `/ui`** : échiquier, coups joués et leurs résultats, parties de référence ; un clic sur un coup avance. Intégrée au serveur, rien n'est chargé d'ailleurs.
- **`gpv-server --local BASE`** : lecture seule sans jeton, sur la machine elle-même uniquement ; écriture et administration refusées.
- Recette : la page est ouverte dans Chromium, qui doit remplir le tableau des coups.

### Kit des testeurs

- **`docs/BETA.md`** : télécharger, dix requêtes, ses propres parties, Python, serveur local, signaler.
- **Construction automatique** (`.github/workflows/release.yml`, `tools/release/kit.sh`) : une étiquette `v…` construit la commande et le serveur pour Linux (statiques), la commande et la bibliothèque C pour Windows, le module Python pour les deux, et une base de démonstration (Lichess, janvier 2013, CC0 : 121 332 parties, 211 Mo). Le tout va dans une version GitHub **en brouillon**, publiée à la main.
- **Formulaires de ticket** : résultat faux, requête lente, autre défaut.
- `gpv --version`.
- **Le serveur HTTP se construit sous Windows** : il s'arrête sur Ctrl+C, la fermeture de sa fenêtre ou la fin de session (il ne connaissait que le signal d'arrêt de Linux).

### Revue du 10 décembre 2026 (avant publication)

- **Fichiers abîmés ou hostiles.** Un numéro de partie faux dans une fiche pouvait faire réserver 60 Go de mémoire et arrêter le programme : la mémoire suit maintenant les parties réellement lues. Trouvé par un nouveau test (`fuzz_store`), qui modifie segments, manifestes, sources, paquets et sauvegardes en refaisant leurs sommes de contrôle : 45 000 fichiers essayés, aucun autre plantage.
- **Surcharge.** Nouvelle recette du serveur : surplus refusé aussitôt (503), sonde qui répond sous la charge, rien de retenu par les clients partis ou muets.
- **Tests automatiques** sur GitHub (`.github/workflows/ci.yml`) : moteur sous Linux et Windows, recettes HTTP, Python et C. Ils partent sur une demande de fusion ou une poussée sur `main` ; ils n'ont pas encore tourné sur GitHub (la partie Linux du moteur a été rejouée en local).
- **Purge.** `gpv base purge --name` efface aussi les enregistrements rejetés à l'import qui portent le nom ; ils restaient dans la source, et aucune commande ne pouvait les effacer (`--record N` en désigne un). Les sources sont réécrites par morceaux : 14 Mio de mémoire au lieu de 1,6 Gio sur 837 Mo de texte, et une source compressée le reste.
- **Exactitude.** Une partie désignée par les index mais introuvable dans la base arrête la requête avec une erreur d'intégrité qui la nomme. Elle était ignorée sans bruit, y compris par le contrôle par tirage.
- **Serveur.**
  - Le jeton est contrôlé avant la lecture du corps de la requête.
  - Les connexions sont bornées, ainsi que le délai d'envoi des en-têtes.
  - Deux imports au plus sont reçus à la fois.
  - Un export est borné en mémoire (`GPV_MAX_EXPORT_BYTES`), et un seul tourne à la fois.
  - Les lots d'import sont réglables (`GPV_IMPORT_BATCH_MIB`).
  - Par défaut, `GPV_ALLOWED_HOSTS` ne contient plus `.ts.net`.
- **Paquets portables** : seuls les chemins gérés d'une base sont acceptés.
- **Écrivain.**
  - Une erreur après la publication ne fait plus perdre une génération durable.
  - Une publication n'écrase jamais un fichier : il est mis de côté dans `abandoned/`.
- **Purge.**
  - Aucune collecte ni récupération ne ramène une génération antérieure à une purge.
  - Une purge publiée n'est plus annoncée en échec.
  - Option `--drop-timestamp`.
- **Publication.**
  - L'image Docker porte des étiquettes OCI, une sonde de santé et les textes de licence.
  - La wheel Python vise `manylinux_2_28`.
  - Le paquet npm n'est plus privé, et il est construit avant publication.
  - `THIRD-PARTY-LICENSES.txt` est ajouté, ainsi que `SECURITY.md`, `CONTRIBUTING.md` (avec la DCO) et `CODE_OF_CONDUCT.md`.
