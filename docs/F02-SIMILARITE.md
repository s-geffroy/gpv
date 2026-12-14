# F02 — Contrôle de similarité du code avec Scid, shakmaty et pgn-reader

Date : 2026-12-04. Outil : `tools/similarity/simcheck.py`. Résultat : **aucun passage copié détecté**.

## Pourquoi

F02 exige que le code de GP-V, y compris celui que des agents produisent, passe un contrôle de similarité avec Scid (GPL-2), shakmaty et pgn-reader (GPL-3) avant fusion. Le lecteur SCID a été écrit d'après des notes de format publiques et l'analyse en boîte noire de bases produites par Scid, qui n'a servi que d'oracle en processus séparé. Ce contrôle vérifie après coup qu'aucun passage de ces projets n'est entré dans le dépôt.

## Règle suivie

- Les sources de référence sont téléchargées dans `work/sim/ref/`, qui est hors de Git (`.gitignore`). Elles ne sont jamais versionnées.
- **Seul le processus de comparaison les lit.** Ni le développeur ni l'agent ne les ouvrent.
- Le rapport ne contient que des **noms de fichiers**, des **scores** et des **lignes de GP-V**, jamais un extrait des références.
- L'outil ne lie aucun code GPL et n'en importe rien. Il compare des empreintes.

## Références (empreintes SHA-256 des archives)

| Projet | Version | Archive | SHA-256 | Fichiers source |
|---|---|---|---|---|
| shakmaty | 0.30.3 | crates.io | `112f3441…fcdc4` | 24 |
| pgn-reader | 0.29.2 | crates.io | `4fe76207…93104` | 12 |
| Scid | v5.2.202603 | github.com/benini/scid, étiquette | `cffc67cd…ac9` | 210 (C, C++, Tcl) |

Témoin indépendant (contrôle négatif) : `cozy-chess` 0.3.4 (MIT). C'est la bibliothèque de règles de GP-V : elle a été écrite sans lien avec shakmaty, dans le même domaine.

## Méthode

On calcule des empreintes de k-grammes de jetons et on en garde un sous-ensemble par *winnowing* (Schleimer, Wilkerson, Aiken, « Winnowing: local algorithms for document fingerprinting », SIGMOD 2003, la méthode de MOSS).
- Avant le calcul, les commentaires sont retirés, les littéraux réduits à `S` (chaîne) et `N` (nombre), et les blancs ignorés.
- **Deux modes** :
  - **exact** : identifiants conservés, en minuscules ; k = 20 jetons. Il trouve une copie telle quelle.
  - **renommé** : tout identifiant qui n'est pas un mot-clé devient `I` ; k = 30. Il trouve une copie dont les noms ont été changés ou la mise en page refaite.
- Fenêtre de *winnowing* : 4.
- Chaque fichier Rust de GP-V (`crates/`, 38 fichiers, tests compris) est comparé à l'ensemble d'une référence. Le **score** est la part de ses empreintes que l'on retrouve dans la référence.
- Les fichiers de moins de 40 empreintes ne sont pas notés : quelques lignes de déclaration y donneraient n'importe quel pourcentage.

### Contrôles

- **Positif 1** : chaque fichier de la référence, identifiants renommés et mise en page changée, doit être retrouvé en mode renommé.
- **Positif 2** : un tiers d'un gros fichier de la référence, collé tel quel (ou renommé), doit être retrouvé.
- **Négatif** : cozy-chess comparé à chaque référence. Cela donne le niveau de ressemblance entre deux codes indépendants du même domaine.

## Résultats

| Référence | Mode | Score max. de GP-V | Fichier GP-V (empreintes communes) | Copie renommée retrouvée (médiane) | Tiers collé retrouvé | Témoin cozy-chess (max.) |
|---|---|---|---|---|---|---|
| shakmaty | exact | **2,5 %** | `meta.rs` (43) | — | 99,97 % | 76,9 % (`util/tests.rs`) |
| shakmaty | renommé | **3,0 %** | `position.rs` (27) | 97,0 % | 96,1 % | 78,5 % (`util/tests.rs`) |
| pgn-reader | exact | **3,0 %** | `zst.rs` (18) | — | 99,5 % | 0,5 % |
| pgn-reader | renommé | **2,6 %** | `zst.rs` (15) | 93,6 % | 100 % | 0,3 % |
| Scid | exact | **0,3 %** | `zst.rs` (2) | — | 98,6 % | 0 % |
| Scid | renommé | **0,07 %** | `store/purge.rs` (2) | 100 % | 79,4 % | 0,1 % |

### Lecture

- **L'outil détecte bien une copie** : 79 à 100 % des empreintes sont retrouvées, même renommées. GP-V reste à 3 % au plus.
- **Les lignes de GP-V en cause** sont toutes des formes imposées par la bibliothèque standard ou par les conventions de Rust :
  - `impl fmt::Display for … { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result` (`position.rs` 298–313) ;
  - `impl<R: Read> Read for … { fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>` (`zst.rs` 123–126, 167–172) ;
  - `#[cfg(test)] mod tests { use super::*;` (`meta.rs` 618–625) ;
  - la correspondance lettre → pièce `'N' => Piece::Knight` (`san.rs` 133–146), dictée par la notation.

  Aucune ne porte de logique propre à une référence.
- **Le témoin négatif cozy-chess atteint 77 % contre shakmaty** sur un seul fichier, `util/tests.rs`. C'est le code de cozy-chess, sous licence MIT. Les deux bibliothèques y alignent de longues tables de tests de perft (une chaîne FEN, puis des nombres), et ces tables deviennent identiques une fois les littéraux réduits à `S` et `N`. Ses autres fichiers restent sous 7,3 %. Ce score illustre la limite de la méthode sur des tables de données. Il ne signale aucune copie.

## Limites

- **Scid est en C, C++ et Tcl ; GP-V est en Rust.** Une traduction ligne à ligne d'une langue à l'autre change les jetons, et une méthode par empreintes ne la voit pas. Ce risque est couvert par la méthode de travail : le code de Scid n'a jamais été lu, et le lecteur SCID a été écrit d'après des notes de format publiques et l'analyse en boîte noire de bases produites par Scid exécuté en processus séparé (en-tête de `crates/gpv-core/src/scid.rs`). Le contrôle couvre la copie directe, même renommée.
- Une copie réécrite à la main, avec une autre structure, échappe à tout contrôle automatique.
- Le contrôle porte sur l'état du dépôt à cette date. Il est à relancer avant chaque fusion vers `main` (F02).

## Reproduire

```sh
mkdir -p work/sim/ref && cd work/sim/ref
curl -sL -o shakmaty.crate   https://crates.io/api/v1/crates/shakmaty/0.30.3/download
curl -sL -o pgn-reader.crate https://crates.io/api/v1/crates/pgn-reader/0.29.2/download
curl -sL -o scid.tar.gz      https://github.com/benini/scid/archive/refs/tags/v5.2.202603.tar.gz
for f in *.crate *.tar.gz; do mkdir -p x-${f%%.*} && tar -xzf $f -C x-${f%%.*}; done
cd -
docker run --rm -v "$PWD:/work" gp-v-dev bash -c 'python3 -I tools/similarity/simcheck.py work/sim/out/report.json crates \
  shakmaty=work/sim/ref/x-shakmaty pgn-reader=work/sim/ref/x-pgn-reader scid=work/sim/ref/x-scid \
  --baseline $(ls -d $CARGO_HOME/registry/src/*/cozy-chess-0.3.4/src)'
```

Le rapport détaillé (`work/sim/out/report.json`) reste local. Il donne, pour chaque fichier de GP-V, son score, le nom du fichier de référence le plus proche et les lignes de GP-V concernées.
