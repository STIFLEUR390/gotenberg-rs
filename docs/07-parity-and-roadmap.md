# 07 — Parité et feuille de route

État réel du code au 27/11/2026, version `0.1.0`. Ce document décrit ce que le binaire **fait**
aujourd'hui, pas ce qu'il fera. Toute ligne « fait » est couverte par un test du dépôt.

## Ce qui est en place

| Domaine | État | Preuve |
|---|---|---|
| `GET /`, `GET+HEAD /health`, `GET /version`, `GET /debug` (désactivé par défaut) | fait | `tests/http.rs` |
| Les 43 routes `POST /forms/...` du contrat, enregistrées | fait | `src/api/routes.rs` |
| `multipart/form-data` en flux vers disque, champ par champ | fait | `tests/http.rs`, `src/api/request.rs` |
| Champ inconnu → `400` nommant le champ ; champ obligatoire absent → `400` | fait | `tests/http.rs` |
| Limites corps / fichier / champ texte → `413` nommant la limite | fait | `tests/http.rs` |
| Erreurs `application/problem+json` (RFC 9457), texte Gotenberg dans `detail` | fait | `src/error.rs` |
| `Accept: text/plain` → corps texte exact de Gotenberg | fait | `tests/http.rs` |
| `Gotenberg-Output-Filename` (assaini, extension ajoutée) et sorties fichier/ZIP | fait | `src/api/output.rs`, `tests/engines.rs`, `tests/pdf.rs` |
| `Content-Disposition` avec `filename` et `filename*=UTF-8''…` | fait | `src/api/output.rs`, `tests/pdf.rs` |
| `downloadFrom` : URL seule ou liste JSON, en-têtes par entrée, échec → `400` | fait | `tests/http.rs`, `src/api/download.rs` |
| `downloadFrom` : filtrage des adresses privées/bouclage/link-local + épinglage DNS | fait | `tests/http.rs` |
| `Gotenberg-Trace` (écho ou UUID), `Gotenberg-Version`, `Gotenberg-Queue-Time` | fait | `tests/http.rs` |
| Ordre des fichiers : upload par défaut, `Gotenberg-File-Order: alnum` | fait | `src/api/request.rs` |
| Un nom de fichier en double est suffixé, jamais écrasé | fait | `tests/http.rs` |
| Authentification Basic et jeton Bearer statique, `/health`, `/version`, `/` exemptés | fait | `tests/http.rs` |
| `--api-root-path` (préfixe de toutes les routes) | fait | `tests/http.rs` |
| CLI + environnement : **l'environnement écrase le flag** | fait | `tests/shutdown.rs` |
| Budget de requête `--api-timeout` → `503` | fait | `src/api/middleware.rs` |
| Arrêt gracieux : SIGTERM/SIGINT, drain borné par `--api-shutdown-timeout` | fait | `tests/shutdown.rs` |
| Office in-process : `office2pdf` pour docx/xlsx/pptx, toujours embarqué | fait | `tests/engines.rs`, `src/engines/office.rs` |
| LibreOffice optionnel : détection, sous-processus prioritaire, profil jetable, timeout, kill | fait | `tests/engines.rs`, `src/engines/libreoffice.rs` |
| Champs LibreOffice documentés non implémentés → `501` nommant le champ | fait | `tests/engines.rs` |
| PDF : grammaire `pages` (`all`, plages, `odd`/`even`/`last`, `!`, liste JSON), erreurs `nativePagesSyntaxError` / `exceedsPageCount` | fait | `src/engines/pdf/pages.rs` |
| PDF structurel : `merge`, `split`, `select`, `delete`, `rotate`, `flatten-form` | fait | `src/engines/pdf.rs`, `tests/pdf.rs` |
| PDF fichiers : `attach` (nom, MIME, `AFRelationship`), `set-bookmarks`, `extract-text`, `extract-attachments` | fait | `src/engines/pdf.rs`, `tests/pdf.rs` |
| File bornée par moteur, `429` + `Retry-After: 1` | fait | `src/api/queue.rs`, `tests/engines.rs` |
| Expansion des `archives` : ratio 20, 10 000 entrées, taille totale, un niveau, chemins réduits | fait | `src/api/request.rs`, `tests/engines.rs` |
| Allow-list / deny-list des hôtes sortants | fait | `src/config.rs`, `tests/engines.rs` |
| Binaire statique `x86_64-unknown-linux-musl` | fait | `docs/07`, CI de release |
| Sentry : 5xx reportables + logs `WARN`/`ERROR` + panics, DSN optionnel (vérifié contre Rustrak, projet 9) | fait | `deploy/sentry.md`, `src/error.rs`, `src/main.rs` |
| Image `scratch` + `deploy/compose.yaml` | écrit, **non construit dans cet environnement** | `deploy/` |

## Ce qui répond `501` aujourd'hui

Les routes de rendu, les opérations PDF qui ne sont pas encore écrites, les options PDF ou LibreOffice
documentées mais non implémentées (par exemple `fileBookmarks`, `format=markdown`) :

| Parent Kanéo | Ce qui manque |
|---|---|
| #9 Moteur PDF `lopdf` | les opérations PDF restantes (`pipe`, stamps, métadonnées, sécurité, formulaires…), la machine à états, `fileBookmarks` et les options LibreOffice `native*` ; les sous-tâches #20 à #22 sont faites |
| #5 Office | ODF et formats hérités (`.odt`, `.doc`, `.xls`, `.ppt`) : nécessitent `soffice` fourni par l'exploitant |
| #10 Renderer HTML/URL | Obscura (seul moteur, pas de Chromium), `convert/*`, `screenshot/*` |
| #8 Qualité | tests de parité générés depuis l'OpenAPI, corpus golden, `cargo fuzz`, CI complète |

Le `501` est un document `problem+json` typé (`.../problems/unimplemented`) qui nomme la route et dit
qu'aucune conversion n'a été tentée. Rien ne renvoie `200` pour un travail non fait.

## Écarts assumés avec Gotenberg 9

| Sujet | Gotenberg 9 | gotenberg-rs |
|---|---|---|
| Corps d'erreur | `text/plain` | `application/problem+json` par défaut, `text/plain` si `Accept: text/plain` |
| Moteur absent | `404` (variante d'image) | `501` explicite tant que le moteur n'est pas écrit |
| PDF partiel | toutes les opérations | `lopdf` couvre pages, attachments, bookmarks et extraction de texte ; le reste répond `501`, les signatures sont refusées sans `dropSignatures` |
| Ordre des fichiers | alphanumérique toujours | ordre d'upload, `alnum` sur demande, valeur appliquée renvoyée |
| `--deny-private-ips` | `false` | `true` |
| Limites corps / fichier | aucune par défaut | 50 MB / 25 MB, surchargeables |
| Archive d'entrée (`archives`) | décompressée | acceptée comme substitut de `files`, décompression pas encore écrite → `501` |
| Moteur de rendu | Chromium, `--chromium-*` | **Obscura seul**, aucun Chromium ; routes `/forms/chromium/*` conservées ; flags `--renderer-*` |
| Office | LibreOffice pour tout | `soffice` s'il est fourni, sinon `office2pdf` embarqué pour docx/xlsx/pptx ; ODF/hérité sans `soffice` ⇒ `501` |
| CSS non supporté | n/a (Chromium) | réécrit quand un équivalent existe, sinon écart assumé et documenté (`docs/06-rust-stack.md`) |

## Feuille de route

L'ordre des parents Kanéo est l'ordre d'implémentation : contrat HTTP et socle (fait), packaging,
moteur PDF (#9), renderer (#10), qualité (#8). Les sous-tâches de chaque parent portent les critères d'acceptation.
