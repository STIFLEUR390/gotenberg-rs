# 06 — Stack Rust retenue

Versions vérifiées sur l'API crates.io le 27/11/2026 (`max_stable_version`). Toute montée de version
majeure doit passer par le test de parité (`docs/05-improvements.md` #13).

## Cœur HTTP

| Crate | Version | Pourquoi |
|---|---|---|
| [`axum`](https://crates.io/crates/axum) | `0.8.9` | handlers typés, extracteurs, `Multipart` intégré, compatible tower. Écosystème le plus actif ; `actix-web` aurait imposé son propre runtime et un modèle d'extracteurs moins composable. |
| [`tokio`](https://crates.io/crates/tokio) | `1.54.1` | runtime, `Semaphore`, `CancellationToken`, `spawn_blocking` pour le CPU PDF. |
| [`tower`](https://crates.io/crates/tower) / [`tower-http`](https://crates.io/crates/tower-http) | `0.7.1` | `TraceLayer`, `RequestBodyLimitLayer`, `TimeoutLayer`, `CatchPanicLayer` : les limites sont des middlewares, pas du code métier. |
| [`multipart`](https://crates.io/crates/multipart) | fourni par axum | parsing `multipart/form-data` en flux, champ par champ, sans charger tout le corps. |
| [`serde`](https://crates.io/crates/serde) / [`serde_json`](https://crates.io/crates/serde_json) | `1.0.154` | stages typés, erreurs RFC 9457, `downloadFrom`. |
| [`mime_guess`](https://crates.io/crates/mime_guess) | `2` | `Content-Type` des sorties. |

Conventions de route : `/forms/chromium/convert/{url,html,markdown}`, `/forms/libreoffice/convert`,
`/forms/pdf/{op}`, `/forms/pdf/pipe`, `/health`, `/version`, `/debug`.

## Moteur PDF

| Crate | Version | Rôle |
|---|---|---|
| [`lopdf`](https://crates.io/crates/lopdf) | `0.47.0` | lecture/écriture PDF, pages, streams, merge, split, métadonnées, chiffrement (RC4/AES), extraction de texte. **Pur Rust**, pas de C. |
| `flate2` (via lopdf) | — | compression des streams. |
| [`image`](https://crates.io/crates/image) | `0.25.9` | décodage des PNG/JPEG pour `stamp-image`. |
| [`printpdf`](https://crates.io/crates/printpdf) | `0.13.0` | *non retenu en v0.1* : excellent pour **créer** un PDF (polices, TTF, positioning), mais ne réécrit pas un PDF existant. Sera utilisé pour `stamp-text` avec polices CJK/TTF, là où le XObject + Base-14 de lopdf ne suffit pas. |
| [`pdfium-render`](https://crates.io/crates/pdfium-render) | `0.9.6` | *non retenu* : rendu raster de très haute qualité, mais impose `libpdfium` (C++). Option de build `--features pdfium` pour `render` quand la fidélité d'impression prime. |
| [`lopdf` extract] | — | `extract-text` en v0.1 ; `pdftotext` (poppler) en option pour la fidélité de mise en page. |
| [`getrandom`](https://crates.io/crates/getrandom) | `0.3.4` | clé aléatoire AES-256 et identifiant `/ID` du trailer pour `encrypt` ; déjà transitif via `office2pdf`. |

Décision structurante : **pas de binaire externe pour éditer un PDF**. Chaque opération est une fonction
`fn(&mut Document) -> Result<...>`, testable avec un PDF généré en mémoire (voir `tests/`).

## Rendu HTML / URL : Obscura, seul moteur

C'est le poste le plus lourd de Gotenberg. Ici, **un seul moteur de navigateur** :

| Moteur | Taille | RAM | Démarrage | Usage |
|---|---|---|---|---|
| [`obscura`](https://github.com/h4ckf0r0day/obscura) `0.2.9` (**le seul**, épinglé) | ~70 Mo | ~30 Mo | instantané | HTML/URL, Markdown, screenshots |

Chromium n'est pas une option : il n'est ni embarqué, ni lancé, ni téléchargé, et aucun flag ne le
sélectionne. Les routes gardent leur préfixe Gotenberg (`/forms/chromium/*`) parce que c'est le contrat.
`--renderer none` ou l'absence du binaire Obscura (`--renderer-bin`/`RENDERER_BIN`, sinon `obscura` sur
`PATH`) fait répondre `404` aux six routes de rendu, comme une variante d'image Gotenberg sans moteur.

```rust
pub trait HtmlRenderer: Debug + Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> RenderCapabilities;
    fn render<'a>(&'a self, job: &'a Job, config: &'a Config, cancel: CancellationToken)
        -> Pin<Box<dyn Future<Output = Result<Vec<Output>, Error>> + Send + 'a>>;
}
```

Obscura parle **CDP** ; le client est écrit directement au-dessus de WebSocket
(`async-tungstenite` 0.32.1 + `futures-util`), pas avec `chromiumoxide` : `chromiumoxide_cdp` 0.9.1 se
faisait tuer par l'OOM sous la limite mémoire de cet environnement, et le protocole utilisé tient en
une poignée de méthodes (contexte, cible, `Page.printToPDF`, `Page.captureScreenshot`,
`Runtime.evaluate`, `Fetch`). Un processus `obscura serve --port 0 --ready-file <chemin> --quiet`
est lancé à la première requête ; `--allow-private-network` n'est ajouté que si `--deny-private-ips=false`.
Chaque requête ouvre sa propre connexion WebSocket, crée un `BrowserContext` et une cible, puis les
libère à la fin ou au `Drop` (annulation, timeout, déconnexion). Un processus mort est redémarré une fois,
puis la requête répond `503`.

### Ce qu'Obscura 0.2.9 rend réellement

Le PDF produit par `Page.printToPDF` est **raster** (pages JPEG, sans couche de texte ni structure) ;
la taille et les marges sont respectées (`MediaBox` Letter/A4…), `singlePage`, `nativePages`,
`scale`, `landscape`, `printBackground`, `paperSize`/`paperWidth`/`paperHeight` et les marges
fonctionnent. Ce qui n'a pas d'équivalent est refusé en `501` typé nommant le champ : `header.html` /
`footer.html`, `preferCssPageSize`, `nativeTaggedPdf`, `nativeBookmarks`, `omitBackground` en PDF, et
`emulatedMediaType` quand il diffère du média natif de la route (impression pour PDF, écran pour les
captures). `emulatedMediaFeatures` accepte les axes qu'Obscura applique
(`prefers-color-scheme`, `prefers-reduced-motion`).

Les captures (`screenshot/*`) acceptent `width`, `height`, `clip`, `selector`, `format`
(`png`/`jpeg`/`webp`), `quality`, `optimizeForSpeed`, `deviceScaleFactor` et `omitBackground` ; le
fichier produit est servi comme un PDF (une image, nom aléatoire, `Content-Disposition`).

### Styles qu'Obscura ne rend pas

Deux réponses, jamais une troisième :

1. **Réécriture** — une passe de compatibilité (`src/engines/css.rs`) transforme ce qui a un équivalent
   dans le sous-ensemble d'Obscura **avant impression** : syntaxes flex héritées (`display:-webkit-box`,
   `-webkit-box-*`), `float: inline-start|inline-end`, propriétés préfixées (`-webkit-*`, `-moz-*`, …),
   unités absolues (`in`, `cm`, `mm`, `q`, `pc`) et unités viewport dynamiques (`dvh`/`svh`/`lvh` → `vh`,
   `dvw`…), `@page` partiel (ses marges deviennent une règle `@media print` sur `body`), `clip: rect(...)`
   (réécrit en `clip-path: polygon(...)`). La passe s'applique au HTML/Markdown téléversé, pas au document
   distant d'une route `url` (servi tel quel par Obscura). Elle est testée en unité (HTML d'entrée → HTML
   réécrit) et par un rendu réel.
2. **Écart assumé** — ce qui n'a pas d'équivalent est listé ci-dessous avec l'effet visible, mesuré contre
   **Obscura 0.2.9**. Le rendu n'est pas présenté comme fidèle à Chromium, et aucun statut ne prétend le
   contraire.

| Construct | Comportement mesuré dans Obscura 0.2.9 | Effet visible / réponse |
|---|---|---|
| `container queries` | les requêtes de taille (`@container (min-width: …)` avec `container-type: inline-size`, nommées ou non) sont appliquées ; les requêtes de style `style(...)` sont ignorées | styles de base conservés pour `style(...)` ; pas de réécriture |
| `subgrid` | sous-ensemble supporté : `grid-template-columns: subgrid` sur une grille parente pleine largeur ; les lignes `subgrid` et les sous-grilles partielles retombent sur une grille normale | alignement des lignes/colonnes partiel ; colonnes désalignées dans les cas non supportés |
| polices variables | `font-variation-settings` multi-axes, `font-optical-sizing` et les plages de graisse `@font-face` sont prises en charge (fixtures amont `variable_font_*`) | pas d'écart connu sur les axes TTF/OTF ; graisse synthétique sinon |
| `@font-face` distant | la police est chargée par le client HTTP de la page ; un échec (hors ligne, domaine bloqué par `--deny-private-ips`) ne remplace pas silencieusement | repli visible sur la pile `font-family` suivante |
| `mix-blend-mode`, `backdrop-filter` | reconnus par le parseur mais non peints : pas de fusion ni de flou d'arrière-plan (vérifié : `multiply` rouge sur cyan reste rouge, pas noir) | élément peint en `source-over` normal ; opacité conservée ; pas de réécriture possible |

Un test de corpus golden (`tests/parity.rs`, activé quand `OBSCURA_BIN` ou `obscura` sur `PATH`) vérifie le
nombre de pages, le `MediaBox` et la présence de l'image raster de `tests/corpus/sample.html` et `sample-styled.html`. Une montée de
version d'Obscura relit ce tableau et le corpus.

## Conversion bureautique

`soffice --headless --convert-to pdf` en sous-processus, profil utilisateur jetable par appel
(`-env:UserInstallation=file:///tmp/...`) pour éviter les verrous, `SIGKILL` au timeout. **Optionnel** :
absent, les routes `/forms/libreoffice/*` répondent 404, comme une variante d'image Gotenberg sans
LibreOffice.

### Moteur OOXML embarqué : `office2pdf` (décision du 28/11/2026)

Le budget image (200 Mo) exclut LibreOffice (~500 Mo installé). Sans bibliothèque embarquée, l'image
`scratch` n'aurait donc **aucune** conversion Office. `office2pdf` 0.11.1 (Apache-2.0) est retenu et
branché :

| Fait vérifié | Valeur |
|---|---|
| Formats | `.docx`, `.xlsx`, `.pptx` uniquement (ni ODF, ni `.doc/.xls/.ppt`, ni `.rtf` en entrée) |
| Poids | 82 Mo mesurés pour la partie office2pdf, polices Typst embarquées comprises |
| Build release musl | 37 min à froid, 18 s ensuite (522 crates) |
| Conversion | vérifiée sur un DOCX minimal (PDF 1 page) puis par un test du dépôt |
| Rôle | **toujours embarqué** ; `soffice` reste prioritaire quand il est configuré |

Ordre de service de `/forms/libreoffice/convert` :

1. `soffice` trouvé (`--libreoffice-bin`/`LIBREOFFICE_BIN` ou `PATH`) → LibreOffice traite tout, ODF et
   formats hérités compris, avec la fidélité la plus proche ;
2. sinon → `office2pdf` pour `docx`/`xlsx`/`pptx` ;
3. sinon (`.odt`, `.doc`, …) → `501` nommant LibreOffice, jamais un faux succès.

Pistes écartées le 28/11/2026, sur des faits et non des impressions :

- `pdfcraft` / `wordcraft` / `gridcraft` (storytold) : moteurs Rust très proches du besoin (stages PDF,
   docx→PDF), mais crates de workspace **non publiées** dont la compilation hors de leur dépôt échoue :
  leur `Cargo.toml` racine patche `krilla` et `hayro` avec des forks internes, et `hayro` 0.7.1 publié
  n'a pas `ColorReplacement`. Les consommer imposerait de recopier leurs patches et de suivre leurs
  forks. Retiré du périmètre par décision.
- `dxpdf` (DOCX seul, Skia C++ → casse la cible musl/scratch), `docxide-pdf` (DOCX seul, expérimental),
   `pandoc` + Typst (`pandoc` est un binaire Haskell externe, donc un sous-processus de plus).

### Budget de taille : 200 Mo, et ce que ça décide

Le binaire de release (et donc l'image `scratch`, qui n'est que ce binaire plus un bundle CA) doit rester
sous **200 Mo**. Mesures du 27-28/11/2026, sur cette machine :

| Option | Poids | Verdict |
|---|---|---|
| Contrat HTTP seul, sans moteur Office | 11 Mo | référence |
| + `office2pdf` lié (polices Typst embarquées) | ~93 Mo au total | ✅ **retenu** : Office in-process dans le budget |
| + `office2pdf` en binaire externe (archive musl publiée) | 33,7 Mo compressé | écarté : sous-processus pour rien |
| LibreOffice installé dans l'image | ~500 Mo | ❌ hors budget, reste externe et optionnel (`--libreoffice-bin`) |

Ce qui est exclu par le budget, c'est d'embarquer LibreOffice ; ce qui est possible, c'est d'embarquer
Word/Excel/PowerPoint. Le plafond est vérifié automatiquement dans le workflow de release, pas seulement
noté ici.

Alternative écartée : lier LibreOfficeKit en C++ (ce que fait `lok` côté Gotenberg) — gain de latence réel,
mais surface C++ et ABI fragile, pour une dépendance qu'on cherche justement à rendre optionnelle.

## Markdown

| Crate | Version | Rôle |
|---|---|---|
| [`pulldown-cmark`](https://crates.io/crates/pulldown-cmark) | `0.13.6` | Markdown → HTML (CommonMark + tables + footnotes). |

Le HTML produit est **assaini** avant impression :

| Crate | Version | Rôle |
|---|---|---|
| [`ammonia`](https://crates.io/crates/ammonia) | `4` | assainissement HTML (équivalent de `bluemonday` chez Gotenberg), listes d'attributs autorisés. |

## Sorties composites

| Crate | Version | Rôle |
|---|---|---|
| [`zip`](https://crates.io/crates/zip) | `9.8.2` | ZIP de sortie (split, render, extract-*, plusieurs fichiers) et lecture des `archives`. |
| [`tempfile`](https://crates.io/crates/tempfile) | `3.27.0` | spool disque par requête, supprimé par `Drop`. |
| [`tokio-util`](https://crates.io/crates/tokio-util) | `0.7.20` | `CancellationToken`, `ReaderStream` (corps de réponse en flux). |
| [`async-tungstenite`](https://crates.io/crates/async-tungstenite) | `0.32.1` | client CDP WebSocket brut vers Obscura, sans codegen `chromiumoxide`. |
| [`futures-util`](https://crates.io/crates/futures-util) | `0.3.34` | flux WebSocket (`StreamExt`) et `Sink::send`. |
| [`regex`](https://crates.io/crates/regex) | `1.13.2` | portée `;scope=<regex>` des `extraHttpHeaders` (déjà transitive via Obscura/CI). |
| [`bytes`](https://crates.io/crates/bytes) | `1` | buffers sans copie. |

## Téléchargements (`downloadFrom`) et webhooks

| Crate | Version | Rôle |
|---|---|---|
| [`reqwest`](https://crates.io/crates/reqwest) | `0.13.5` | client HTTP, `rustls` (pas d'OpenSSL), redirections contrôlées, proxy. |
| [`url`](https://crates.io/crates/url) | `2` | parsing et comparaison d'URL. |

Filtrage SSRF maison (pas de crate dédiée fiable) : résolution DNS, refus loopback / RFC1918 / link-local /
ULA, re-résolution après redirection, `--download-from-max-redirects`.

## Observabilité : Sentry, rien d'autre

| Crate | Version | Rôle |
|---|---|---|
| [`sentry`](https://crates.io/crates/sentry) | `0.49.6` | capture des erreurs et des logs, `--sentry-dsn` optionnel |
| [`sentry-tracing`](https://crates.io/crates/sentry-tracing) | `0.49.6` | branche `tracing` sur Sentry (WARN/ERROR, breadcrumbs) |
| [`tracing`](https://crates.io/crates/tracing) / `tracing-subscriber` | `0.1.44` | logs console JSON, `RUST_LOG` |

Pas d'OpenTelemetry, pas de Prometheus, pas de `/metrics`. La rétention est un réglage serveur de Rustrak
(voir `deploy/sentry.md`) ; le binaire, lui, n'expose aucune donnée en dehors de sa console et du DSN
configuré. Rien de sensible n'est joint aux événements : contenu de fichiers, corps de requête,
`Authorization` et cookies ne sont jamais attachés, `send_default_pii` est à `false`, et les `4xx` comme les
`501` ne sont pas reportés. Sans feature `logs` ni `metrics` : seuls les événements comptent.

## Configuration et CLI

| Crate | Version | Rôle |
|---|---|---|
| [`clap`](https://crates.io/crates/clap) | `4.5` | flags `--api-port`, `--api-timeout`… **et** variables d'environnement (`API_PORT`) via `env`, exactement la convention Gotenberg. |
| [`humantime`](https://crates.io/crates/humantime) | `2` | durées `30s`, `5m`. |
| [`byte-unit`](https://crates.io/crates/byte-unit) | `5` | tailles `5MB`, `1GB`. |

## Qualité

| Outil | Usage |
|---|---|
| `cargo nextest` | tests rapides. |
| `cargo fuzz` (libFuzzer) | parseur PDF, sélecteurs de pages, décodeur de stages. |
| `cargo clippy -- -D warnings` | CI. |
| `cargo deny` | licences + CVE des dépendances. |
| `cargo-audit` | vulnérabilités. |
| `serde_yaml` (`0.9`, dev) | relit l'OpenAPI vendored dans `tests/parity.rs` (déjà transitif via `office2pdf`). |
| `libfuzzer-sys` (`0.4`, fuzz) | harnais `cargo-fuzz` pour `pages::parse` et `lopdf::Document::load_mem`. |

## Ce qui n'a pas de crate satisfaisant

- **PDF/A remediation** : aucun crate Rust ne convertit un PDF arbitraire en PDF/A vérifié. Trois options,
  toutes hors v0.1 : veraPDF en sous-processus (Java), `ghostscript` (`-dPDFA`), ou écrire les corrections
  soi-même (ICC OutputIntent, XMP, fontes embarquées) — c'est un projet en soi. D'où la position :
  `remediate` **valide** et **rapporte**, il ne prétend pas corriger.
- **Signature PAdES** : `openssl`/`rsa` + structuration CMS à la main est faisable ; la v0.1 expose la route
  et répond 501 avec un message explicite, plutôt qu'une signature non conforme.
- **Horodatage RFC 3161** : idem (`reqwest` + parseur ASN.1 via `der`/`x509-cert` si on l'implémente).

Ces trois-là sont les seuls endroits où Gotenberg (via litho) restera devant en v1.
