# 07 — Parité et feuille de route

État réel du code au 21/12/2026, version `0.1.0`. Ce document décrit ce que le binaire **fait**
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
| CLI + environnement : **l'environnement écrase le flag**, alias `serve`, `--version` avec commit/date | fait | `tests/shutdown.rs`, `src/config.rs` |
| Budget de requête `--api-timeout` → `503` | fait | `src/api/middleware.rs` |
| Arrêt gracieux : SIGTERM/SIGINT, drain des requêtes en vol borné par `--api-shutdown-timeout`, second signal immédiat | fait | `tests/shutdown.rs` |
| Office in-process : `office2pdf` pour docx/xlsx/pptx, toujours embarqué | fait | `tests/engines.rs`, `src/engines/office.rs` |
| LibreOffice optionnel : détection, sous-processus prioritaire, profil jetable, timeout, kill | fait | `tests/engines.rs`, `src/engines/libreoffice.rs` |
| Champs LibreOffice documentés non implémentés → `501` nommant le champ | fait | `tests/engines.rs` |
| PDF : grammaire `pages` (`all`, plages, `odd`/`even`/`last`, `!`, liste JSON), erreurs `nativePagesSyntaxError` / `exceedsPageCount` | fait | `src/engines/pdf/pages.rs` |
| PDF structurel : `merge`, `split`, `select`, `delete`, `insert`, `rotate`, `flatten-form` | fait | `src/engines/pdf.rs`, `src/engines/pdf/ops.rs`, `tests/pdf.rs` |
| PDF fichiers : `attach` (nom, MIME, `AFRelationship`), `detach`, `set-bookmarks`, `extract-text`, `extract-attachments`, `metadata` (lecture JSON) | fait | `src/engines/pdf.rs`, `src/engines/pdf/ops.rs`, `tests/pdf.rs` |
| PDF flux : `optimize`, `compress`, `uncompress`, `encrypt`/`decrypt` (aes256/aes128/rc4-128/rc4-40) | fait | `src/engines/pdf/ops.rs`, `src/engines/pdf/pipe.rs`, `tests/pdf.rs` |
| PDF décoratif : `stamp-text`, `stamp-image`, `stamp-pdf`, `watermark` (stage), `set-metadata` | fait | `src/engines/pdf/stamps.rs`, `src/engines/pdf/ops.rs`, `tests/pdf.rs` |
| PDF `pipe` : stages typés, validation d'ordre avant exécution, `501` pour `remediate`/`sign`/`pdfa` | fait | `src/engines/pdf/pipe.rs`, `tests/pdf.rs` |
| Renderer Obscura 0.2.9 (seul moteur, aucun Chromium) : processus unique sur port éphémère + `--ready-file`, `--allow-private-network` seulement si `--deny-private-ips=false` | fait | `src/engines/obscura.rs`, `tests/renderer.rs` |
| Renderer : un `BrowserContext` + une connexion CDP par requête, libération à la fin ou au `Drop`, isolation cookies/`localStorage`, `CancellationToken` à la déconnexion, redémarrage unique puis `503`, file `--renderer-max-queue-size` (`429`) | fait | `src/engines/obscura.rs`, `tests/renderer.rs` |
| `/forms/chromium/convert/{html,markdown,url}` : `index.html` requis, `url` `http(s)` uniquement, papier/marges/`scale`/`landscape`/`singlePage`/`nativePages`/`printBackground`, `waitDelay`/`waitFor*`, `failOn*` (défaut `[499,599]` → `409`), `cookies`, `extraHttpHeaders` (≤ 64, `;scope=<regex>`), `userAgent`, `emulatedMediaFeatures`, `stages` PDF | fait | `src/engines/obscura.rs`, `tests/renderer.rs` |
| `/forms/chromium/screenshot/{html,markdown,url}` : `width`/`height` (800×600), `clip`, `selector`, `format` png/jpeg/webp, `quality` 1–100, `optimizeForSpeed`, `deviceScaleFactor`, `omitBackground` ; sortie servie comme un PDF | fait | `src/engines/obscura.rs`, `tests/renderer.rs` |
| Markdown : `index.html` limité au texte, commentaires et `{{ toHTML "<fichier>" }}` (sinon `400`), CommonMark + tables/footnotes (`pulldown-cmark`), assainissement `ammonia` | fait | `src/engines/markdown.rs`, `tests/renderer.rs` |
| Passe CSS de compatibilité avant impression (flex/float hérités, préfixes, unités absolues/viewport, `@page` partiel, `clip: rect` → `clip-path`) | fait | `src/engines/css.rs`, `tests/renderer.rs` |
| Corpus golden HTML : nombre de pages, `MediaBox`, image raster (pas de couche de texte dans le PDF Obscura) ; activé quand `OBSCURA_BIN` ou `obscura` est disponible, sinon vérifie le `404` du moteur absent | fait | `tests/parity.rs`, `tests/corpus/expected.json` |
| Parité OpenAPI générée, corpus golden (PDF/DOCX/HTML), fuzz `pages`/`lopdf`, `cargo deny`, CI (fmt, clippy, tests, musl x86_64/aarch64, fuzz build) | fait | `tests/parity.rs`, `tests/corpus/`, `fuzz/`, `deny.toml`, `.github/workflows/ci.yml` |
| File bornée par moteur, `429` + `Retry-After: 1` | fait | `src/api/queue.rs`, `tests/engines.rs` |
| Expansion des `archives` : ratio 20, 10 000 entrées, taille totale, un niveau, chemins réduits | fait | `src/api/request.rs`, `tests/engines.rs` |
| Allow-list / deny-list des hôtes sortants | fait | `src/config.rs`, `tests/engines.rs` |
| Binaires statiques musl `x86_64` et `aarch64`, release GitHub + `SHA256SUMS` | fait (workflows ; aucun tag poussé ici) | `.github/workflows/ci.yml`, `.github/workflows/release.yml` |
| Sentry : 5xx reportables + logs `WARN`/`ERROR` + panics, DSN optionnel (vérifié contre Rustrak, projet 9) | fait | `deploy/sentry.md`, `src/error.rs`, `src/main.rs` |
| Image `scratch` + `deploy/compose.yaml` (sans Obscura ni LibreOffice embarqués : externes optionnels) | écrit, **non construit dans cet environnement** | `deploy/`, `.github/workflows/release.yml` |

## Ce qui répond `501` aujourd'hui

Les opérations PDF qui ne sont pas encore écrites, les options PDF ou LibreOffice documentées mais non
implémentées, et les options du renderer sans équivalent dans Obscura 0.2.9 :

| Parent Kanéo | Ce qui manque |
|---|---|
| #9 Moteur PDF `lopdf` | les opérations PDF hors périmètre initial (`compose`, `redact`, `set-form`, `form`, `convert-colors`, `flatten-transparency`, `autotag`, `render`, `validate`, `remediate`, `sign`, `timestamp`), les options `fileBookmarks`, `format=markdown`, `dedup`, `recompressImages`, `subsetFonts`, et les options LibreOffice `native*` |
| #5 Office | ODF et formats hérités (`.odt`, `.doc`, `.xls`, `.ppt`) : nécessitent `soffice` fourni par l'exploitant |
| #10 Renderer HTML/URL | `header.html`/`footer.html`, `preferCssPageSize`, `nativeTaggedPdf`, `nativeBookmarks`, `omitBackground` sur `convert`, `emulatedMediaType` non natif, `emulatedMediaFeatures` hors `prefers-color-scheme`/`prefers-reduced-motion` (chacun nommé dans le `detail`) |

Le `501` est un document `problem+json` typé (`.../problems/unimplemented`) qui nomme la route ou le champ
et dit qu'aucune conversion n'a été tentée. Rien ne renvoie `200` pour un travail non fait. Un renderer
absent (`--renderer none`, binaire introuvable) répond `404` sur les six routes `/forms/chromium/*`.

## Écarts assumés avec Gotenberg 9

| Sujet | Gotenberg 9 | gotenberg-rs |
|---|---|---|
| Corps d'erreur | `text/plain` | `application/problem+json` par défaut, `text/plain` si `Accept: text/plain` |
| Moteur absent | `404` (variante d'image) | renderer absent ⇒ `404` ; options PDF/LibreOffice non écrites ⇒ `501` nommant le champ ; moteur PDF (lopdf) partiel |
| PDF partiel | toutes les opérations | `lopdf` couvre pages, attachments, bookmarks, texte, `pipe`, métadonnées, sécurité, stamps et flux ; le reste répond `501`, les signatures sont refusées sans `dropSignatures` |
| `optimize` | dédup/compression images/sous-ensembles de polices | GC des objets orphelins + compression des flux + object streams ; `dedup`, `recompressImages` et `subsetFonts` explicites répondent `501` |
| `extract-text` | `format=markdown` et options invisibles/artéfacts/annotations | `format=text` (pages jointes par form-feed) ; les autres options répondent `501` |
| `pipe` | `remediate`, `sign`, `timestamp`, `pdfa` | validation et exécution des stages supportés ; ces stages répondent `501` typé, jamais un faux succès |
| Ordre des fichiers | alphanumérique toujours | ordre d'upload, `alnum` sur demande, valeur appliquée renvoyée |
| `--deny-private-ips` | `false` | `true` |
| Limites corps / fichier | aucune par défaut | 50 MB / 25 MB, surchargeables |
| Archive d'entrée (`archives`) | décompressée | décompressée sous limites (ratio 20, 10 000 entrées, total corps, un niveau) |
| Moteur de rendu | Chromium, `--chromium-*` | **Obscura seul**, aucun Chromium ; routes `/forms/chromium/*` conservées ; flags `--renderer-*` |
| Office | LibreOffice pour tout | `soffice` s'il est fourni, sinon `office2pdf` embarqué pour docx/xlsx/pptx ; ODF/hérité sans `soffice` ⇒ `501` |
| CSS non supporté | n/a (Chromium) | réécrit quand un équivalent existe (HTML/Markdown téléversés ; pas les pages `url`), sinon écart assumé et documenté dans `docs/06-rust-stack.md` |
| PDF depuis le renderer | texte vectoriel, en-têtes/pieds, balisage, signets | PDF **raster** Obscura 0.2.9 (pas de couche de texte) ; en-têtes/pieds, `preferCssPageSize`, `nativeTaggedPdf`, `nativeBookmarks` ⇒ `501` |

## Feuille de route

L'ordre des parents Kanéo était l'ordre d'implémentation : contrat HTTP et socle, packaging, moteur PDF
(#9), renderer (#10), qualité (#8) — ces parents sont faits en v0.1.0. Les limites restantes sont celles
listées ci-dessus (options PDF/LibreOffice/renderer non écrites, CSS hors sous-ensemble Obscura, PDF raster).
