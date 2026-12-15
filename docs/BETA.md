# GP-V bêta : essayer en 15 minutes

Merci d'essayer GP-V. Ce guide s'adresse aux développeurs : il suppose une ligne de commande, et Python si vous voulez l'API.

GP-V est un moteur de base de données pour les parties d'échecs. Sa promesse : **des réponses exactes, ou qui disent ce qu'elles ne savent pas**. Ce que nous cherchons avant tout, ce sont donc les **résultats faux**. Viennent ensuite les lenteurs, puis tout ce qui gêne.

## 1. Télécharger

Sur la page **Releases** du dépôt, prenez la dernière version bêta :

| Fichier | Contenu |
|---|---|
| `gpv-VERSION-linux-x86_64.tar.gz` | la commande `gpv` et le serveur `gpv-server`, sans dépendance (toute distribution x86-64), la bibliothèque C |
| `gpv-VERSION-windows-x86_64.zip` | les mêmes pour Windows x64 |
| `gpv-*.whl` | le module Python (CPython 3.10 ou plus récent ; Linux et Windows) |
| `gpv-VERSION-demo-lichess-2013-01.tar.gz` | une base prête à interroger : les parties Lichess de janvier 2013 (licence CC0) |
| `SHA256SUMS` | les empreintes |

Linux :

```bash
sha256sum -c --ignore-missing SHA256SUMS
tar xzf gpv-*-linux-x86_64.tar.gz && export PATH="$PWD/$(ls -d gpv-*-linux-x86_64):$PATH"
tar xzf gpv-*-demo-lichess-2013-01.tar.gz               # crée le répertoire demo/
gpv --version
gpv base stat demo
```

Windows 10 ou 11 (PowerShell) :

```powershell
Expand-Archive gpv-*-windows-x86_64.zip -DestinationPath .
tar xzf (Get-Item gpv-*-demo-lichess-2013-01.tar.gz)    # le tar fourni avec Windows
$env:PATH = "$((Get-Item gpv-*-windows-x86_64).FullName);$env:PATH"
gpv --version
```

Dans PowerShell, une requête qui contient des guillemets doit les doubler : `gpv query demo 'count games where result = ""1-0""'`. C'est une règle de PowerShell quand il passe des arguments à un programme.

macOS n'est pas encore fourni. Il se construit depuis les sources (`README.md`, « Construire »).

## 2. Dix requêtes

Une requête VQL se lance par `gpv query BASE "REQUÊTE"`. Sous Linux, mettez-la entre apostrophes `'…'` quand elle contient des guillemets.

```bash
gpv query demo 'count games'
gpv query demo 'count games where result = "1-0"'
gpv query demo 'count games where elo.white >= 2000 by result'
gpv query demo 'count games where contains moves "e4 c5 Nf3 d6"'
gpv query demo 'count games where reaches line "d4 Nf6 c4 e6"'          # quel que soit l'ordre des coups
gpv query demo 'count games where classification ~ "Sicilian"'           # ouverture atteinte, d'après les coups
gpv query demo 'moves where position = fen "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1" limit 5'
gpv query demo 'count games where reaches material "KRPkr"'              # finale tour et pion contre tour
gpv query demo 'games where elo.white >= 2200 and elo.black >= 2200 limit 5'
gpv query demo 'explain count games where contains moves "e4 e5 Nf3 Nc6 Bb5"'
```

Chaque compte arrive avec un **certificat** : combien de parties ont été décidées, combien restent inconnues, et si un zéro est un zéro certain. `explain` donne en plus le plan d'exécution : les index utilisés, et ce qui a été relu et rejoué pour vérifier.

Ensuite :
- une partie entière : `gpv base game demo NUMÉRO` ;
- le langage complet : `gpv language`, ou `docs/VQL.md` ;
- ce que contient la base : `gpv base content demo`.

## 3. Vos propres parties

```bash
gpv base create ma-base
gpv base import ma-base parties.pgn autres.pgn.zst      # PGN brut ou compressé zstd ; bases SCID .si4/.si5 aussi
gpv base aggregate ma-base && gpv base compact ma-base  # facultatif : plus rapide, mêmes réponses
gpv query ma-base 'count games where player ~ "dupont"'
```

L'import par défaut utilise des lots de 512 Mio ; comptez environ 1,3 Gio de mémoire au plus. `--batch-mib 128` réduit la mémoire, au prix de la vitesse.

Les fichiers mensuels de Lichess (<https://database.lichess.org>) s'importent tels quels, sans les décompresser.

## 4. Python

```bash
pip install gpv-*-manylinux_2_28_x86_64.whl     # ou le fichier win_amd64 sous Windows
```

```python
import gpv

with gpv.open("demo") as db:
    page = db.query('count games where contains moves "e4 c5"')
    print(page["count"], page["certificate"]["verdict"])
    for row in db.rows('games where elo.white >= 2200 limit 20'):
        print(row["white"], row["black"], row["result"])
    print(db.language()["examples"][:3])
```

## 5. Le serveur HTTP (facultatif)

```bash
mkdir -p jetons && head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > jetons/api_read_token
GPV_BASE="$PWD/demo" GPV_WRITE=0 GPV_CREATE=0 GPV_TOKEN_DIR="$PWD/jetons" GPV_LISTEN=127.0.0.1:8787 gpv-server
```

Dans un autre terminal :

```bash
curl -s http://127.0.0.1:8787/                       # le service se décrit lui-même
curl -s -H "Authorization: Bearer $(cat jetons/api_read_token)" \
     -d '{"query": "count games where result = \"1-0\""}' http://127.0.0.1:8787/v1/query
```

Le contrat complet est servi sur `/v1/openapi.json` (`docs/HTTP.md`). Sous Windows, `gpv-server.exe` se lance de la même façon, avec les variables posées par `$env:NOM = "…"` ; il s'arrête par Ctrl+C ou en fermant sa fenêtre. Il est construit et vérifié par nos tests automatiques, mais pas encore essayé par un utilisateur.

## 6. L'interface pour les joueurs

Le serveur affiche aussi une page d'exploration, sur votre propre machine, sans jeton :

```bash
gpv-server --local demo            # Windows : gpv-server.exe --local demo
```

Ouvrez ensuite <http://127.0.0.1:8787/ui> dans votre navigateur. Elle affiche un échiquier, et la liste des coups joués depuis la position, avec le nombre de parties, les résultats et l'Elo moyen. Un clic sur un coup avance d'une position ; la flèche gauche revient en arrière. Un clic sur une partie de référence l'affiche en PGN. En mode `--local`, le serveur n'écoute que votre machine et refuse toute écriture. Ctrl+C l'arrête.

## 7. Signaler

Ouvrez un ticket sur le dépôt et choisissez le formulaire qui convient :
- **Résultat faux** : la requête exacte, ce que vous attendiez et pourquoi, la réponse obtenue ;
- **Requête lente** : la requête, la durée, la base, et la sortie de `explain` ;
- **Autre défaut** : plantage, erreur incompréhensible, installation, documentation.

N'envoyez pas de données personnelles réelles : un PGN inventé, ou la base de démonstration, suffit presque toujours. Une vulnérabilité ne va jamais dans un ticket : voir `SECURITY.md`.

## 8. Limites connues de la bêta

- **Le format de base peut changer d'une bêta à l'autre.** Une base s'ouvre avec la version qui l'a construite ; à chaque nouvelle bêta, retéléchargez la base de démonstration et réimportez vos fichiers.
- Windows est construit et lancé dans nos tests automatiques, mais il a été peu utilisé. Vos retours sous Windows sont précieux.
- Les mesures publiées (`docs/PERFORMANCE.md`) viennent d'une machine partagée : ce sont des ordres de grandeur.
