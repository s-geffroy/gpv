# Noms d'ouvertures : provenance

- Source : `lichess-org/chess-openings`, commit `48a8c0e733facfdc9a3723fe882e51ec28014074` (20 novembre 2026).
- Licence : CC0-1.0 (`COPYING.txt`, copié tel quel). Le README du dépôt la donne ainsi : « As a collection of facts, this data set is in the public domain. […] released under the CC0 Public Domain Dedication. »
- Fichiers `a.tsv` à `e.tsv` : copiés sans modification. Colonnes : `eco`, `name`, `pgn`.
- Empreintes SHA-256 :
  - `a.tsv` 3282e4c9155289a29224f9a85fba0decb46efa35c2fa5e39662d2ac48fb0f793
  - `b.tsv` 2744a3890879bd9dce79093147fe5b6c3a9d9d42a3388af698e67b6829be1c48
  - `c.tsv` 447bbd4b15d68067b150faf12bf66aa14b18582cf80d736aaa7c0081131806ef
  - `d.tsv` 1cf4057a8aece94f27bb3f278ad410ee2844831a642364eeceaafa091dbcceda
  - `e.tsv` 48c6f6645b031a5937c8386839debab0e2e48837251687ba1afb6369677f8546
- GP-V compile ces fichiers dans le binaire (`vql::library`). La version de la bibliothèque est affichée par `explain`.
- Pour mettre à jour : remplacer les fichiers par ceux d'un nouveau commit, puis changer ce fichier et la constante `OPENINGS_SOURCE`. Les mêmes requêtes peuvent alors désigner d'autres positions : c'est une nouvelle version de la bibliothèque, jamais une modification des parties.
