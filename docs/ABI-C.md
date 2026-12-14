# GP-V — bibliothèque : ABI C et binding Python natif (S3.8)

5 décembre 2026, tranche S3.8. Exigences : AAPI02 (bibliothèque et ABI C stable), AAPI08 (binding Python natif), recette AT41. Version d'ABI **0.2** (14 décembre 2026 : `gpv_language` et `gpv_content`) : avant 1.0, rien n'est garanti d'une version à l'autre (FIN27).

## 1. Ce qui est livré

| Artefact | Linux x86-64 | Windows x64 |
|---|---|---|
| Bibliothèque partagée | `libgpv.so` | `gpv.dll` et sa bibliothèque d'import `libgpv.dll.a` (mingw-w64) |
| Bibliothèque statique | `libgpv.a` | `libgpv.a` |
| En-tête | `crates/gpv-ffi/include/gpv.h` (le même pour les deux) | |
| Roue Python | `gpv-0.1.0-cp310-abi3-manylinux_2_28_x86_64.whl` (liée par Zig contre glibc 2.28) | `gpv-0.1.0-cp310-abi3-win_amd64.whl` |

- La crate `crates/gpv-ffi` (bibliothèque `gpv`) porte l'ABI. Sa couche sûre `host` porte tout le travail. Elle est partagée avec le binding Python : même registre, mêmes codes, même JSON.
- La crate `crates/gpv-py` est le module natif `gpv._gpv` (PyO3, ABI stable de CPython ≥ 3.10). Le paquet pur Python `gpv` l'enveloppe.
- Windows est **construit et lié ici, pas exécuté** : la machine de développement est sous Linux. Les objets viennent de la chaîne mingw-w64 (`x86_64-pc-windows-gnu`). Un programme MSVC appelle `gpv.dll` à travers l'ABI C, mais une bibliothèque d'import `.lib` MSVC n'est pas encore produite.
- Édition de liens statique : Linux `-lpthread -ldl -lm -lrt -lutil` ; Windows `-lkernel32 -lntdll -luserenv -lws2_32 -ldbghelp -lsynchronization`.

## 2. Règles de l'ABI

- **Handles opaques.** `gpv_base` (une base ouverte) et `gpv_cancel` (un drapeau d'annulation). La bibliothèque les alloue et les libère : `gpv_close`, `gpv_cancel_free`. Les deux acceptent un pointeur nul.
- **Codes d'erreur.** Toute fonction faillible rend un `int32_t`, `GPV_OK` (0) en cas de succès. `gpv_last_error()` donne le message du dernier échec **du thread appelant**. Il reste valide jusqu'au prochain appel `gpv_*` de ce thread. En cas d'échec, aucune sortie n'est écrite.

  | Code | Nom | Sens |
  |---|---|---|
  | 1 | `GPV_INVALID` | argument, opération ou option invalide ; écriture par un handle de lecture |
  | 2 | `GPV_IO` | entrée-sortie (base absente comprise) |
  | 3 | `GPV_CORRUPT` | base corrompue, jamais réparée en silence |
  | 4 | `GPV_VERSION` | version de format non prise en charge |
  | 5 | `GPV_LOCKED` | un autre écrivain tient la base |
  | 6 | `GPV_STALE` | préparé sur une génération qui n'est plus courante ; rien n'est écrit |
  | 7 | `GPV_CONFLICT` | une politique d'unicité refuse l'opération |
  | 8 | `GPV_DISK_FULL` | place insuffisante ; rien n'est écrit |
  | 9 | `GPV_OVERFLOW` | un compteur d'identifiants déborderait |
  | 10 | `GPV_SYNTAX` | erreur de syntaxe VQL |
  | 11 | `GPV_CURSOR` | curseur d'une autre requête ou génération |
  | 12 | `GPV_BUDGET` | budget épuisé, résultat partiel non demandé |
  | 13 | `GPV_INTEGRITY` | deux façons de répondre divergent (`docs/VQL.md` §3.6 bis) |
  | 14 | `GPV_CANCELLED` | arrêtée par un `gpv_cancel` |
  | 15 | `GPV_NOT_FOUND` | objet absent |
  | 16 | `GPV_NULL` | pointeur requis nul |
  | 17 | `GPV_UTF8` | chaîne non UTF-8 |
  | 18 | `GPV_FORKED` | handle ouvert par un autre processus |
  | 19 | `GPV_PANIC` | panique interne rattrapée ; le handle peut être inutilisable |

- **Mémoire.** Une chaîne (`char *`) ou un tampon (`uint8_t *`, longueur) rendus par la bibliothèque appartiennent à l'appelant. Il les libère avec `gpv_free_string` ou `gpv_free_bytes`, jamais avec `free`. Les chaînes passées en entrée sont UTF-8, terminées par NUL, et seulement empruntées pendant l'appel. Les E/S et l'allocateur fournis par l'hôte (option d'AAPI02) ne sont pas livrés.
- **Aucune panique ne traverse la frontière.** Chaque point d'entrée tourne sous `catch_unwind` et transforme une panique en `GPV_PANIC`. Un verrou empoisonné par une panique est signalé ensuite par le même code, au lieu de provoquer une nouvelle panique.
- **Threads.** Un `gpv_base` s'utilise depuis plusieurs threads à la fois. Les lectures s'exécutent en parallèle, les écritures une à la fois (verrou lecteurs-écrivain autour de la base). `gpv_last_error` est propre à chaque thread. Un `gpv_cancel` se lève depuis n'importe quel thread.
- **Annulation.** `gpv_query` reçoit un `gpv_cancel` facultatif. Le drapeau est lu avant chaque version examinée, y compris pendant l'échantillon et `certify`. La requête rend alors `GPV_CANCELLED` ; une requête ne publie rien, il n'y a donc rien à défaire. Les imports et les paquets ne s'annulent pas encore.
- **Un écrivain par base.** Le registre interne du processus refuse un second handle écrivain sur la même base (chemin canonique) **avant** de toucher au verrou de fichier. Fermer un handle de lecture ne relâche jamais le verrou de l'écrivain. Un autre processus reçoit `GPV_LOCKED` par le verrou de fichier (T01).
- **`fork()`.** Un handle appartient au processus qui l'a ouvert : dans l'enfant, toute fonction rend `GPV_FORKED`. L'enfant peut appeler `gpv_close`. La mémoire est alors abandonnée, et le verrou, partagé avec le parent, n'est pas relâché.
- **Versions.** `gpv_abi_version()` vaut `GPV_ABI_VERSION` (`majeure << 16 | mineure`). `gpv_format_version()` donne la version de format écrite (0.2), `gpv_library_version()` la version de la bibliothèque. Ajouter une fonction augmente la mineure : un programme accepte une bibliothèque de même majeure et de mineure au moins égale à celle de son en-tête.

## 3. Fonctions

| Domaine | Fonctions |
|---|---|
| Versions, erreurs, mémoire | `gpv_abi_version`, `gpv_format_version`, `gpv_library_version`, `gpv_last_error`, `gpv_free_string`, `gpv_free_bytes` |
| Ouverture | `gpv_create(path)`, `gpv_open(path, GPV_OPEN_READ ou GPV_OPEN_WRITE, &h)`, `gpv_close`, `gpv_generation` |
| Auto-découverte | `gpv_language` (VQL décrit pour un programme, sans base), `gpv_content` (ce que contient la base) ; `docs/HTTP.md` §2 bis |
| Administration non destructive | `gpv_stat`, `gpv_verify` (les problèmes sont des données, le code reste `GPV_OK`), `gpv_backup(dest)` |
| Import (écrivain) | `gpv_import(données, longueur, options)`, `gpv_import_file(chemin, options)` : PGN brut ou zstd, puis publication ; ce qui était durable le reste même en cas d'échec |
| Requêtes | `gpv_query(texte, options, cancel)` : une page JSON (`docs/VQL.md` §3.6) ; `gpv_game(version)` : octets de la version tels qu'acquis ; `gpv_cancel_new`, `_set`, `_reset`, `_free` |
| Curation (écrivain) | `gpv_curate(génération attendue, opération JSON, auteur, raison)` : une opération du journal, celle que `gpv base journal` affiche ; rend les identifiants créés |
| Paquets | `gpv_package(dest, options)`, `gpv_delta(depuis, dest, options)`, `gpv_apply_delta(delta, clé publique hex)`, `gpv_unpack(paquet, dest)` |

**Options (objets JSON, pointeur nul accepté).** Un champ inconnu est refusé (`GPV_INVALID`).
- Import : `{"origin", "partial", "keep_prefix", "batch_mib"}`.
- Requête : `{"ir", "after", "reference", "budget", "partial", "certify", "verify", "seed", "unknown", "all"}`. `verify` vaut `none`, `sample` (défaut) ou `full` (`docs/VQL.md` §3.6 bis, K22). `ir` lit le texte comme du GP-V-IR ; `all` rend toutes les lignes en une réponse.
- Réponse : la page JSON de `docs/VQL.md` §3.6. Son `certificate.certainty` dit ce qu'elle prouve : `certain` avec aucune ligne signifie qu'aucune partie de la base ne correspond (§3.6 bis).
- Paquet : `{"no_sources", "notice", "key_hex"}`.

**Curation.** `gpv_curate` passe par `Base::curate`, extraite du rejeu du journal : le rejeu et l'ABI appliquent une opération par le même code. Les identifiants que porte une opération de création sont ignorés, les nouveaux sont rendus (`{"generation", "player"?, "event"?, "link"?}`). Une correction porte une source : elle reste dans `gpv base` et n'est pas encore dans l'ABI.

## 4. Binding Python

```python
import gpv

gpv.create("/data/bases/demo")
with gpv.open("/data/bases/demo", write=True) as db:
    db.import_file("games.pgn")
    page = db.query('games where white ~ "carlsen" limit 10', certify=False)
    for row in db.rows('games where white ~ "carlsen"'):   # suit les curseurs
        pgn = db.game(row["version"])
    db.curate({"CreatePlayer": {"player": 0}}, author="op-1", expected=db.generation)
```

- **API.**
  - Module : `gpv.open(path, write=False)`, `gpv.create`, `gpv.unpack`, `gpv.Cancel`, `gpv.abi_version`, `gpv.format_version`.
  - `Base` : `query`, `rows`, `game`, `import_pgn`, `import_file`, `curate`, `stat`, `verify`, `backup`, `package`, `delta`, `apply_delta`, `generation`, `writer`, `close`, gestionnaire de contexte.
  - Les options sont des arguments nommés, et les résultats des `dict`.
- **Erreurs.** Chaque code devient une sous-classe de `gpv.Error`, qui porte `code` et `message` :
  - `QuerySyntaxError`, `CursorError`, `BudgetError`, `IntegrityError`, `CancelledError` ;
  - `LockedError`, `StaleError`, `ConflictError`, `DiskFullError`, `CounterOverflowError` ;
  - `StorageError`, `CorruptError`, `FormatVersionError`, `NotFoundError`, `ForkedError` ;
  - `InvalidError`, qui regroupe aussi les codes 16 et 17 ; `InternalError`.
- **Threads.** Le verrou de l'interpréteur est relâché pendant tout le travail du moteur : des threads Python qui partagent une `Base` interrogent en parallèle.
- **Même API que le client HTTP (SDK02).** `gpv.connect(url, token=…)` rend un client HTTP doté des mêmes méthodes ; `tests/http/test_client.py` compare les deux. Trois différences : `backup` y prend un nom et non un chemin, `batch_mib` y est refusé (c'est un réglage du serveur), et les paquets n'y sont pas offerts.
- **Un seul écrivain.** Le binding n'ouvre jamais en écriture une base tenue par un autre écrivain : `LockedError` (T01, FIN15).

## 5. Recette

- **`tests/abi/run.sh`** :
  - les fonctions déclarées par `gpv.h` sont exactement celles qu'exportent `libgpv.so` et `gpv.dll` (26) ;
  - `tests/abi/abi_test.c`, qui n'utilise que `gpv.h`, est compilé avec `-Wall -Wextra -Werror` puis exécuté sous **AddressSanitizer et LeakSanitizer**, lié une fois à la bibliothèque partagée et une fois à la statique. Il vérifie :
    - versions ; pointeurs nuls ; second écrivain refusé ; lecteur à côté de l'écrivain ;
    - import, puis pagination jusqu'au bout du curseur ; certificat d'une réponse vide ;
    - erreurs de syntaxe, de curseur et d'options ; annulation ; lecture d'une partie ;
    - 8 threads × 40 requêtes sur un même handle ;
    - curation, puis écriture périmée (`GPV_STALE`) ;
    - `fork()` : `GPV_FORKED` dans l'enfant, puis le parent écrit encore ;
    - `stat`, `verify`, sauvegarde, paquet, dépaquetage et lecture du paquet ;
    - le verrou d'écriture est libre après fermeture.
  - LeakSanitizer fonctionne dans le conteneur : il signale une fuite volontaire, et les handles non fermés d'un programme témoin.
  - **Deux builds successifs (AT41, avant 1.0).** Le programme compilé au passage précédent est d'abord exécuté, sans recompilation, contre la nouvelle bibliothèque. C'est ce qui a été fait sur la bibliothèque refondue autour de `host`.
  - **Windows x64.** Exports de `gpv.dll` égaux à l'en-tête ; un programme C lié à la DLL et à la bibliothèque statique.
- **`tests/python/run.sh`** :
  - construit la roue avec maturin 1.16 ;
  - l'installe dans un environnement virtuel neuf, en dehors de `/work`, pour que le paquet vienne bien de la roue ;
  - exécute les mêmes cas (`tests/python/test_gpv.py`, 10 tests) ;
  - construit la roue Windows et vérifie son contenu.

**Mesures sur PGN Mentor** (4 806 573 versions ; `work/s38`) :
- **Résultats identiques à la CLI.** Les lignes et le certificat de trois requêtes (noms, structure Carlsbad, mat en h7 et date) sont les mêmes par Python et par `gpv query`.
- **Requêtes en parallèle.** `count games where date certain in 1990..1991` prend 2,5 s seule. À 2 threads, il faut 3,0 s, et à 4 threads 4,2 s, contre 10,4 s en série. Les réponses sont identiques.
- **Correction du cœur.** Le premier essai donnait 25,9 s à 4 threads. Le cache de blocs de chaque segment (8 blocs) était partagé : les parcours concurrents se chassaient mutuellement leurs blocs courants. Désormais chaque thread trouve tous les blocs mais n'évince que les siens (8 par thread, 32 par segment). Les requêtes à un seul thread gardent leur temps : Carlsbad 12,3 s, Elo 12,7 s, motif combiné 76,1 s.

## 6. Ce qui manque à AAPI02 et AAPI08

- Exécution sous Windows (aucune machine Windows ici), bibliothèque d'import MSVC `.lib`, et collecte différée sous Windows tant qu'un fichier est ouvert : non vérifiées.
- E/S et allocateur fournis par l'hôte (option) ; annulation des imports ; import SCID et corrections dans l'ABI.
- Publication de la crate et des roues : elle attend l'autorisation de publication.
- Compatibilité binaire garantie : seulement à partir de 1.0 (FIN27).
