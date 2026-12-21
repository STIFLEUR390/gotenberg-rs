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
| [`obscura`](https://github.com/h4ckf0r0day/obscura) `0.2.7` (**le seul**) | ~70 Mo | ~30 Mo | instantané | HTML/URL, Markdown, screenshots |
| [`typst`](https://crates.io/crates/typst) `0.15.1` (option, sans navigateur) | ~30 Mo | ~40 Mo | instantané | Markdown et gabarits natifs, pagination déterministe |

Chromium n'est pas une option : il n'est ni embarqué, ni lancé, ni téléchargé, et aucun flag ne le
sélectionne. Les routes gardent leur préfixe Gotenberg (`/forms/chromium/*`) parce que c'est le contrat.

```rust
#[async_trait]
pub trait HtmlRenderer: Send + Sync {
    async fn render(&self, job: RenderJob, cancel: CancellationToken) -> Result<Output>;
    fn capabilities(&self) -> Caps;   // printToPDF? headers/footers? screenshots?
    fn name(&self) -> &'static str;
}
```

Obscura parle **CDP**, le protocole de Chrome : `chromiumoxide` sert de client, et c'est le seul moteur
lancé (`obscura serve --port 0` puis lecture du port dans `--ready-file`). Le nom de la crate ne doit pas
tromper : aucun Chromium n'est installé ni démarré.

`chromiumoxide` `0.9.1` : lancement du navigateur, `Target.createBrowserContext`, `Page.navigate`,
`Page.printToPDF`, `Page.captureScreenshot`, `Runtime.evaluate`.

Alternatives écartées : **Chromium lui-même**, par décision produit (300+ Mo de binaire, 200+ Mo de RAM par
navigateur, ~2 s de démarrage, et un comportement qui casse à chaque version — voir `docs/04-limits.md` §11) ;
[`headless_chrome`](https://crates.io/crates/headless_chrome) `1.0.22` (synchrone, bloquant, pas de contexte
isolé) ; `wkhtmltopdf` (Qt4, abandonné).

### Styles qu'Obscura ne rend pas

Deux réponses, jamais une troisième :

1. **Réécriture** — une passe de compatibilité transforme ce qui a un équivalent dans le sous-ensemble
   d'Obscura avant impression : anciennes syntaxes `flex`/`float`, propriétés préfixées, unités exotiques,
   `@page` partiel, `clip` hérité. La transformation est testée (HTML d'entrée → HTML réécrit) et ne change
   jamais la sémantique du document, seulement sa forme.
2. **Écart assumé** — ce qui n'a pas d'équivalent est listé ci-dessous, avec l'effet visible. Le rendu n'est
   pas présenté comme fidèle à Chromium, et aucun statut ne prétend le contraire.

| Construct (à confirmer) | Effet attendu dans le PDF | Réponse |
|---|---|---|
| `container` queries | média/`@container` ignorés, styles de base appliqués | assumé |
| sous-grilles `subgrid` | alignement partiel sur la grille parente | assumé |
| polices variables (axes intermédiaires) | instance par défaut utilisée | assumé |
| `@font-face` distant non accessible | repli sur la pile `font-family` | assumé |
| `mix-blend-mode`, `backdrop-filter` | ignorés, opacité conservée | assumé |

Ce tableau est l'état **attendu**, pas mesuré : chaque ligne est vérifiée contre la version d'Obscura épinglée
au moment de l'intégration du renderer (Kanéo #10 / #43), et corrigée si le moteur fait mieux ou autre chose.
Une montée de version du moteur relit le tableau ; un test de corpus golden (`tests/corpus/`) vérifie page
count et boîte de texte des documents de référence.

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
