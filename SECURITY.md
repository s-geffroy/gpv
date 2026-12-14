# Sécurité

## Versions suivies

GP-V est en version 0.1, en développement. Seule la dernière version publiée reçoit des correctifs de sécurité.

| Version | Correctifs |
|---|---|
| 0.1.x (la dernière) | oui |
| antérieures | non |

## Signaler une vulnérabilité

**N'ouvrez pas de ticket public.** Utilisez le signalement privé de GitHub :
<https://github.com/s-geffroy/gpv/security/advisories/new>.

Ce canal est provisoire ; il sera remplacé par une adresse dédiée avant la version 1.0.

Merci d'indiquer :
- la version (ou le commit) et la manière d'utiliser GP-V : serveur HTTP, bibliothèque C, module Python, ligne de commande ;
- ce qu'il faut faire pour reproduire, avec une base ou un PGN minimal si possible ;
- l'effet constaté : lecture ou écriture non autorisée, plantage, corruption, consommation de ressources, fuite d'une donnée personnelle.

Ne joignez pas de données personnelles réelles : un PGN inventé suffit.

## Ce qui suit

- Accusé de réception sous 7 jours.
- Première évaluation sous 30 jours : nous confirmons ou non la vulnérabilité, avec sa gravité.
- Un correctif est publié avec une note dans `CHANGELOG.md` et un avis de sécurité GitHub. Le signalement est crédité, si vous le souhaitez.
- Nous vous proposons une date de divulgation coordonnée, en général 90 jours au plus après le signalement.

## Périmètre

Concernés : le moteur (`gpv-core`), l'ABI C (`gpv-ffi`), le module Python, la commande `gpv`, le serveur HTTP (`gpv-server`) et son image Docker, le client TypeScript.

Hors périmètre :
- un déploiement qui expose le serveur sans jetons, ou avec des jetons faibles ;
- les outils de test, les oracles et les témoins de banc, qui ne sont pas livrés.

Le modèle de menace et les bornes du serveur sont décrits dans `docs/HTTP.md` §4 et `docs/EXPLOITATION.md`.

## Dépendances

`cargo audit` contrôle `Cargo.lock` contre les avis RustSec. Il est installé dans l'image de développement (`devenv/Dockerfile`), et se lance avant chaque publication.
