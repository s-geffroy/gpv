# Contribuer à GP-V

Merci de votre intérêt. GP-V est un moteur de base de données pour les parties d'échecs. L'exactitude passe avant la vitesse : une contribution doit garder les réponses exactes et le certificat qui les accompagne.

## Avant de commencer

- **Un défaut** : ouvrez un ticket, avec ce qu'il faut pour le reproduire. Une vulnérabilité suit `SECURITY.md`, jamais un ticket public.
- **Un changement de contrat stable** passe d'abord par une RFC, écrite dans un ticket et décidée avant le code. Sont stables : le format de fichier (`docs/FORMAT.md`), l'ABI C (`gpv.h`), l'API HTTP (`docs/HTTP.md`, `openapi.json`) et le langage VQL (`docs/VQL.md`).

## Construire et tester

```bash
cargo build --workspace
cargo test --workspace --no-fail-fast
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Les recettes de l'ABI C, du module Python et du serveur HTTP sont dans `tests/abi`, `tests/python` et `tests/http`. Elles supposent l'image de développement (`devenv/Dockerfile`), qui contient toutes les chaînes d'outils :

```bash
docker build -t gp-v-dev devenv
docker run --rm -v "$PWD:/work" gp-v-dev bash tests/http/run.sh
```

Le conteneur travaille sous l'uid 1003 : le dépôt doit lui être accessible en écriture, ou ajoutez `--user root -e HOME=/root`.

Une demande de fusion :
- ajoute un test qui échoue sans elle, pour un défaut ;
- passe toutes les commandes ci-dessus ;
- met à jour la documentation et `CHANGELOG.md` si le comportement visible change ;
- ne publie aucun résultat de banc avec des noms de joueurs.

### Dérogations aux règles de calcul

`clippy::arithmetic_side_effects` signale tout calcul qui pourrait déborder. Certains modules le désactivent en entier ; chacun porte la raison en tête, sous le mot `Derogation`. Liste à jour : `grep -rl "allow(clippy::arithmetic_side_effects)" crates`. Propriétaire : le mainteneur du dépôt. Échéance (décidée le 14 décembre 2026) : réexamen avant la version 1.0, en commençant par `store/`. N'en ajoutez pas sans raison écrite.

## Licence des contributions

GP-V est sous `MIT OR Apache-2.0`, au choix de l'utilisateur. Une contribution est reçue sous ces mêmes deux licences.

**Aucun code soumis à une licence incompatible** n'est recopié, traduit ni adapté. Cela vaut notamment pour le code sous GPL : Scid, par exemple, sert de témoin en processus séparé, jamais de source. Toute nouvelle dépendance est justifiée par son besoin, sa licence, sa maintenance et ses tests ; aucune dépendance sous GPL ou AGPL n'est liée au moteur, à l'ABI ni aux modules.

## Certificat d'origine (DCO)

Chaque commit porte une ligne `Signed-off-by` qui certifie le [Developer Certificate of Origin 1.1](https://developercertificate.org/) :

```bash
git commit -s
```

La ligne doit donner votre nom et une adresse joignable.

## Code produit par des agents IA

Une grande part de GP-V a été écrite avec un agent IA (Claude Code), sous la direction et la revue d'un humain. Les contributions produites avec un agent sont acceptées aux mêmes conditions que les autres :
- **un humain en répond** : il signe le DCO, a relu le code et peut l'expliquer ;
- l'aide d'un agent est déclarée dans le message de commit, par une ligne `Co-Authored-By:` ou une mention en clair ;
- un agent ne reçoit ni secret ni donnée personnelle réelle ;
- la règle sur les licences ci-dessus s'applique aussi à ce que l'agent produit.

## Conduite

Les échanges suivent `CODE_OF_CONDUCT.md`.
