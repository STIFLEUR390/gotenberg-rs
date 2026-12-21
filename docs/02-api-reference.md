# 02 — Surface d'API de Gotenberg 9 (contrat à respecter)

Référence machine : `docs/reference/openapi-gotenberg-9.yaml` (48 opérations, 5532 lignes, copié depuis
`https://gotenberg.dev/openapi.yaml`). Ce document est le résumé lisible ; en cas de doute, l'OpenAPI gagne.

Toutes les routes sont servies sur le port **3000** sous `--api-root-path` (`/` par défaut).

## Routes

### Système

| Méthode | Route | Réponse |
|---|---|---|
| `GET` | `/` | note texte : « Gotenberg has no UI » |
| `GET, HEAD` | `/health` | JSON `{"status":"up","details":{...}}` |
| `GET` | `/version` | version en texte |
| `GET` | `/debug` | JSON modules / versions moteurs / flags (si `--api-enable-debug-route`) |

Pas de route `/metrics` : les métriques partent en **push OTLP** vers un collecteur
(`OTEL_METRICS_EXPORTER`, `none` par défaut). Le scraping Prometheus passe par le collecteur, pas par
Gotenberg.

### Chromium

> Le préfixe de route appartient au contrat et ne change pas ; le moteur derrière n'est **pas**
> Chromium mais [Obscura](https://github.com/h4ckf0r0day/obscura). Voir `docs/06-rust-stack.md`.

| Méthode | Route |
|---|---|
| `POST` | `/forms/chromium/convert/url` |
| `POST` | `/forms/chromium/convert/html` |
| `POST` | `/forms/chromium/convert/markdown` |
| `POST` | `/forms/chromium/screenshot/url` |
| `POST` | `/forms/chromium/screenshot/html` |
| `POST` | `/forms/chromium/screenshot/markdown` |

Champs principaux des routes `convert` : `url` **ou** `files` (dont un `index.html`), `paperWidth`,
`paperHeight` (pouces), `paperSize` (`A0…A6`, `B4`, `B5`, `Letter`, `Legal`, `Tabloid`), `landscape`,
`marginTop`, `marginBottom`, `marginLeft`, `marginRight` (pouces, défaut **0.39**), `preferCssPageSize`,
`printBackground`, `omitBackground`, `scale` (**0.1–2.0**), `header.html` / `footer.html` (fichiers),
`nativePages`, `nativeBookmarks`, `nativeTaggedPdf`, `waitDelay` (doit être < timeout API),
`waitForExpression`, `waitForSelector`, `waitForWindowStatus`, `extraHttpHeaders` (JSON, ≤ 64 entrées),
`cookies` (JSON), `userAgent`, `emulatedMediaType` (`screen`/`print`), `emulatedMediaFeatures` (JSON),
`failOnHttpStatusCodes` (JSON, défaut **`[499,599]`**), `failOnResourceHttpStatusCodes`,
`ignoreResourceHttpStatusDomains`, `failOnResourceLoadingFailed`, `failOnConsoleExceptions`,
`failOnConsoleMessageTypes`, `skipNetworkIdleEvent` / `skipNetworkAlmostIdleEvent` (booléens, défaut
`true` d'après l'OpenAPI : n'attend pas `networkIdle` ; `false` attend).

Screenshots : `width` (défaut **800**), `height` (**600**), `clip` (défaut `false` : page entière ; `true` :
viewport seul), `selector` (premier élément visible, prioritaire sur `clip`), `format`
(`png`/`jpeg`/`webp`, défaut `png`), `quality` (1–100, défaut 100, validé pour tous les formats, appliqué
au JPEG), `optimizeForSpeed`, `deviceScaleFactor` (défaut 1.0).

Markdown : le template `index.html` n'accepte que du texte, des commentaires et des actions
`{{ toHTML "<fichier>" }}` ; le HTML produit est assaini avant impression.

Tout champ inconnu renvoie **400** (pas d'ignorance silencieuse).

Limites connues avec Obscura 0.2.9 (réponses `501` typées, jamais d'option ignorée) : `header.html` /
`footer.html`, `preferCssPageSize`, `nativeTaggedPdf`, `nativeBookmarks`, `omitBackground` sur les routes
`convert`, `emulatedMediaType` différent du média natif de la route (PDF = impression, capture = écran), et
les `emulatedMediaFeatures` hors `prefers-color-scheme` / `prefers-reduced-motion`. Le PDF rendu est raster
(pages JPEG, sans couche de texte) ; la passe CSS de compatibilité s'applique aux fichiers HTML/Markdown
téléversés, pas au document distant d'une route `url` (voir `docs/06-rust-stack.md`). Les routes `convert`
acceptent `stages` (pipeline PDF appliqué au PDF rendu) ; les routes `screenshot` ne l'acceptent pas.

### LibreOffice

| Méthode | Route |
|---|---|
| `POST` | `/forms/libreoffice/convert` |

Champs (liste exacte : celle de l'OpenAPI vendored) : `files`, `archives`, `downloadFrom`, `stages`,
`password`, `locale`, `paperSize`, `paperWidth`, `paperHeight`, `landscape`, `nativePages`, `singlePage`,
`skipEmptyPages`, `updateIndexes`, `showTrackedChanges`, `exportFormFields`, `allowDuplicateFieldNames`,
`nativeBookmarks`, `exportBookmarksToPdfDestination`, `exportPlaceholders`, `exportNotes*`,
`exportHiddenSlides`, `useTransitionEffects`, `nativeQuality`, `nativeLosslessImageCompression`,
`nativeReduceImageResolution`, `nativeMaxImageResolution`, `nativeWatermark*`, `nativePdfa`, `nativePdfua`,
`nativeTaggedPdf`, `initialView`, `initialPage`, `magnification`, `zoom`, `pageLayout`,
`openBookmarkLevels`, `resizeWindowToInitialPage`, `centerWindow`, `openInFullScreenMode`,
`displayPDFDocumentTitle`, `hideViewer*`.

Il n'y a **pas** de champ `merge` : plusieurs documents donnent un ZIP, sauf si un stage `merge` les joint.
Chaque document produit `<nom>.<ext>.pdf` (`report.docx` → `report.docx.pdf`).

Moteur : `soffice` s'il est configuré (`--libreoffice-bin` ou `PATH`), sinon le moteur OOXML embarqué
(`office2pdf`) pour `.docx`, `.xlsx`, `.pptx`. Un format ODF ou hérité (`.odt`, `.doc`, …) sans `soffice`
répond **`501`** en nommant LibreOffice, jamais un faux succès. Les options LibreOffice non implémentées
(`native*`, `landscape`, `password`, `stages`…) répondent `501` en nommant le champ.

### PDF — une route par stage + méta-routes

| Méthode | Route |
|---|---|
| `POST` | `/forms/pdf/pipe` (pipeline générique, `stages` requis) |
| `POST` | `/forms/pdf/{op}` pour chaque opération ci-dessous |
| `POST` | `/forms/pdf/info`, `/metadata`, `/bookmarks`, `/attachments`, `/form`, `/validate` (lecture → JSON) |

Opérations (`{op}`) : `attach`, `autotag`, `compose`, `convert-colors`, `decrypt`, `delete`, `detach`,
`encrypt`, `extract-attachments`, `extract-text`, `flatten-form`, `flatten-transparency`, `insert`, `merge`,
`optimize`, `redact`, `remediate`, `render`, `rotate`, `select`, `set-bookmarks`, `set-form`, `set-metadata`,
`sign`, `split`, `stamp-image`, `stamp-pdf`, `stamp-text`, `timestamp`.

## Champs communs à toutes les routes `POST`

| Champ | Sémantique |
|---|---|
| `files` | fichiers à traiter, un upload chacun |
| `archives` | ZIP décompressés, chaque entrée compte comme un `files` |
| `downloadFrom` | JSON `[{"url": "...", "extraHttpHeaders": {...}, "filename": "..."}]`, téléchargés avant traitement |
| `stages` | JSON de stages ordonnés (conversions + `pipe` uniquement) |

Les routes `screenshot`, les routes mono-stage et les routes de lecture répondent **400** si `stages` est
présent.

## En-têtes

### Requête

| En-tête | Effet |
|---|---|
| `Gotenberg-Output-Filename` | nom du résultat **sans** extension (l'extension est ajoutée, même si le nom en a une : `report.pdf` → `report.pdf.pdf`) ; caractères interdits remplacés par `_` |
| `Gotenberg-Trace` | identifiant de corrélation, renvoyé tel quel (renommable via `--api-correlation-id-header`) |
| `Gotenberg-Webhook-Url` | upload du résultat au lieu d'une réponse (→ `204 No Content`) |
| `Gotenberg-Webhook-Method` | `POST` (défaut), `PUT`, `PATCH` |
| `Gotenberg-Webhook-Events-Url` | obligatoire avec le webhook, et inversement (sinon 400) |
| `Gotenberg-Webhook-Extra-Http-Headers` | JSON d'en-têtes ajoutés à l'upload et à l'événement |
| `Authorization` | Basic ou Bearer OIDC selon les flags |
| `traceparent`, `baggage` | W3C Trace Context, propagation OpenTelemetry |

### Réponse

`Content-Type` (pdf / image / zip / json / text), `Content-Disposition` (avec `filename*=UTF-8''…`),
`Gotenberg-Trace`, `Gotenberg-Version`, `Gotenberg-Queue-Time` (ms passées en file), `Traceparent`,
`Gotenberg-Remediation-Residual`, `Gotenberg-Remediation-Rolled-Back`, et `Gotenberg-File-Order-Applied`
(ordre réellement utilisé, voir `docs/05` #11).

## Nommage des sorties

| Cas | Nom |
|---|---|
| un seul fichier | lui-même |
| plusieurs fichiers | ZIP |
| PDF depuis URL/HTML | nom aléatoire |
| document Office | `report.docx.pdf` |
| merge | nom du premier fichier |
| split | `report_0.pdf`, `report_1.pdf`… (index à partir de **0**) |
| pages rendues | `report_1.png`, `report_2.png`… (à partir de **1**) |

## Codes d'erreur et sémantique

| Statut | Cause |
|---|---|
| 400 | champ / stage / en-tête manquant ou invalide, ou stage en échec sur un fichier (le message nomme l'élément) |
| 401 | identifiants absents ou faux (auth activée) |
| 403 | URL sortante bloquée par le filtrage (page chargée, `downloadFrom`, webhook, TSA) |
| 404 | route inconnue, ou moteur absent de la variante d'image |
| 405 | méthode non supportée (liste les méthodes valides) |
| 409 | la page chargée par le moteur de rendu a répondu une erreur (ou un `failOn*` a échoué) |
| 413 | corps trop gros (`--api-body-limit`) |
| 415 | pas de `multipart/form-data` |
| 422 | LibreOffice a dépassé `--libreoffice-max-memory` |
| 429 | file du moteur pleine (`--renderer-max-queue-size`, `--libreoffice-max-queue-size`) |
| 500 | autre échec (crash moteur) |
| 503 | timeout global (`--api-timeout`, 30 s par défaut, file incluse) ou crash / mémoire du moteur de rendu |
| 499 | (non standard) le client a abandonné la requête |

Le corps d'erreur est du **texte brut** (`text/plain; charset=UTF-8`), pas du JSON. Exemple :

```
Invalid form data: form field 'paperSize' is invalid (got 'A9', want A0, A1, A2, A3, A4, A5, B4, B5, Letter, Legal or Tabloid)
```

Avec webhook, l'erreur part sur `Gotenberg-Webhook-Events-Url` en `{"event":"webhook.error", "status":…,
"message":…}`.

## Stage `remediate`

Profils : PDF/A-1b/2b/3b/4, PDF/UA-1, PDF/UA-2, Factur-X (et combinaisons PDF/A + PDF/UA). Répond **200**
même si des violations subsistent : le compteur est dans `Gotenberg-Remediation-Residual` (`0` = conforme).
`Gotenberg-Remediation-Rolled-Back` liste les corrections annulées parce qu'elles perdaient des pages, du
texte ou des images.

## Règles d'ordre des stages

Validées **avant** exécution, 400 avec la règle violée :

1. `decrypt` en premier ; `render`, `extract-attachments`, `extract-text` en dernier.
2. Au plus un `remediate`, un `encrypt`, un `sign`, un `timestamp` par liste.
3. Après `remediate` : seulement `encrypt`, `optimize`, `sign`, `timestamp`, `render`,
   `extract-attachments`, `extract-text`.
4. Après `encrypt` : seulement `optimize`, `render`, `extract-attachments`, `extract-text`.
5. Après `sign`/`timestamp` : seulement `sign`, `timestamp`, `render`, `extract-attachments`, `extract-text`.
6. `encrypt` est incompatible avec `sign`, `timestamp`, et un `remediate` PDF/A ou Factur-X.
7. `decrypt` est incompatible avec `sign` et `timestamp`.

## Réécriture vs mise à jour incrémentale

| Effet | Stages |
|---|---|
| fichier réécrit (signature perdue, sauf `dropSignatures`) | `select`, `delete`, `insert`, `merge`, `split`, `compose`, `encrypt`, `decrypt`, `flatten-form`, `redact`, `remediate`, `convert-colors`, `flatten-transparency`, `optimize` |
| mise à jour incrémentale (signature conservée) | `rotate`, `stamp-*`, `set-form`, `set-metadata`, `set-bookmarks`, `attach`, `detach`, `autotag`, `sign`, `timestamp` |
| inchangé | `render`, `extract-attachments`, `extract-text` |

## Sélection de pages

Grammaire (pages comptées à partir de 1) :

```
3 | 2-5 | 3- | -3 | odd | even | last | all
```

Comma-séparé, `!` préfixe une exclusion : `odd,!1`, `!last`. Sans inclusion explicite, la sélection part de
toutes les pages. Une page hors bornes ou une sélection vide → 400.

## Ordre d'entrée des fichiers

Les stages traitent les PDF dans l'ordre **alphanumérique des noms de fichiers**. C'est une décision
surprenante (elle ignore l'ordre d'upload) et une source classique de bugs côté appelant ; voir
`docs/05-improvements.md`, amélioration #11.

## Écarts assumés de gotenberg-rs

Cette référence décrit le contrat Gotenberg 9, qui reste la cible. L'implémentation de ce dépôt s'en
écarte volontairement sur plusieurs points, chacun couvert par un test (`docs/07-parity-and-roadmap.md`) :

| Sujet | gotenberg-rs |
|---|---|
| Corps d'erreur | `application/problem+json` (RFC 9457) par défaut, avec le texte Gotenberg exact dans `detail` ; `Accept: text/plain` renvoie ce texte seul |
| Moteur non écrit | `501 Not Implemented`, document typé nommant la route ; aucune conversion n'est tentée et rien ne renvoie `200` |
| Moteur de rendu | Obscura 0.2.9 uniquement (`--renderer obscura`), aucun Chromium ; `--renderer none` ou binaire absent ⇒ `404` sur `/forms/chromium/*` ; PDF raster sans couche de texte ; options sans équivalent ⇒ `501` nommant le champ (`docs/06-rust-stack.md`) |
| PDF partiel | `merge`, `split`, `select`, `delete`, `insert`, `rotate`, `flatten-form`, `attach`, `detach`, `set-bookmarks`, `extract-text`, `extract-attachments`, `metadata`, `set-metadata`, `optimize`, `encrypt`, `decrypt`, `stamp-text`, `stamp-image`, `stamp-pdf`, `pipe` (stages typés, ordre validé) fonctionnent ; les autres opérations PDF, `format=markdown`, `fileBookmarks`, `dedup`/`recompressImages`/`subsetFonts` et les options non écrites répondent `501` nommant le champ/la route |
| Ordre des fichiers | ordre d'upload par défaut ; `Gotenberg-File-Order: alnum` pour l'ordre Gotenberg ; `Gotenberg-File-Order-Applied` dit lequel a servi |
| `downloadFrom` | `http`/`https` uniquement, adresses privées refusées par défaut (`--deny-private-ips=false` pour l'ancien comportement) |
| Limites | corps 50 MB, fichier 25 MB par défaut (`--api-body-limit`, `--api-max-file-size`) |
| Chromium | jamais lancé ni fourni ; les routes `/forms/chromium/*` gardent leur nom (contrat) et sont servies par Obscura, sans flag `--chromium-*` ; CSS réécrit localement ou écarts documentés |
| Office | `soffice` prioritaire s'il est fourni ; sinon `office2pdf` embarqué pour docx/xlsx/pptx ; ODF et formats hérités sans `soffice` ⇒ `501` nommant LibreOffice |
