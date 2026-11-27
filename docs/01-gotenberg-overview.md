# 01 — Gotenberg : état des lieux (recherche, novembre 2026)

Sources : [gotenberg.dev/docs](https://gotenberg.dev/docs) (version 9.x, 77 pages), le
[README du dépôt](https://github.com/gotenberg/gotenberg), `go.mod`, et le code source local
`/home/herold/Projects/tauri/gotenberg` (commit `153339ad`, branche `main`).

## Ce qu'est Gotenberg

Une API HTTP unique, empaquetée en image Docker, qui transforme et manipule des documents :

- **Conversion en PDF** : URL, HTML (+ assets), Markdown via **Chromium headless** ; documents bureautiques
  (Word, Excel, PowerPoint, OpenDocument…) via **LibreOffice**.
- **Capture d'images** : screenshot d'une URL, d'un HTML, d'un Markdown.
- **Traitement PDF** : merge, split, select, delete, insert, compose (N-up), rotate, stamp texte/image/PDF,
  métadonnées, signets, formulaires (remplir/aplatir), pièces jointes, extraction de texte, couleurs,
  transparence, rédaction, PDF/A + PDF/UA (remediation), signature, horodatage RFC 3161, chiffrement,
  optimisation, rendu d'images de pages.
- **Livraison** : réponse directe (fichier ou ZIP) ou webhook (upload + événement JSON).

Contrat d'appel : `POST` en `multipart/form-data`, réponse binaire. Pas de SDK imposé :
[clients communautaires](https://gotenberg.dev/docs/getting-started/clients) et une spec
[OpenAPI](https://gotenberg.dev/openapi.yaml) (vendored ici : `docs/reference/openapi-gotenberg-9.yaml`).

## Les trois moteurs

| Moteur | Rôle | Techno | Note |
|---|---|---|---|
| Chromium headless | URL/HTML/Markdown → PDF, screenshots | piloté par `chromedp` (dép. Go), CDP | binaire externe, lourd |
| LibreOffice | Office → PDF | `lok`, petit programme bâti sur LibreOfficeKit | binaire externe, lourd |
| **litho** | toutes les opérations PDF | bibliothèque Go `github.com/gotenberg/litho` | pur Go, in-process |

Détail important : depuis la v9, le moteur PDF n'est plus un assemblage de binaires externes (qpdf, pdftk,
exiftool…) mais **litho**, une bibliothèque Go. C'est un changement d'architecture majeur qui rend la v9
beaucoup plus proche de ce qu'une réimplémentation Rust peut viser.

## Variantes d'image

- `gotenberg/gotenberg:9` : Chromium + LibreOffice + litho.
- `gotenberg/gotenberg:9-chromium` : sans LibreOffice.
- `gotenberg/gotenberg:9-libreoffice` : sans Chromium.

Les routes d'un moteur absent répondent **404** en nommant le chemin. Chaque variante embarque litho.

## Modèle mental (repris de `/docs/about`)

1. Gotenberg lit le formulaire : fichiers, archives ZIP, URLs à télécharger.
2. Une route de conversion passe les fichiers à Chromium ou LibreOffice ; une route PDF saute cette étape.
3. Il exécute les **stages** demandés, dans l'ordre.
4. Il répond, ou pousse le résultat au webhook.

Rien n'est conservé entre deux requêtes : pas de base, pas de file persistante, pas d'état. On peut donc
scaler horizontalement en empilant des conteneurs derrière un load balancer.

## Deux façons d'obtenir le même résultat

Concept central de la v9 : un champ `native*` demande au moteur de faire le travail **pendant** la production
du PDF (ex. `nativePdfa`, `nativeTaggedPdf`, `nativePages`), tandis qu'un **stage** le fait **après**, de la
même façon sur toutes les routes (`remediate`, `autotag`, `select`). La doc recommande le stage dans presque
tous les cas, parce qu'il vérifie son résultat — le champ natif, lui, n'est jamais contrôlé.

C'est exactement la faille de conception que ce projet Rust corrige : **une seule voie, vérifiée**.

## Chiffres et écosystème

- Licence MIT, auteur Julien Neuhart, sponsorisé (TheCodingMachine, pdfme, PDFBolt…).
- Image Docker : plusieurs centaines de Mo (Chromium + LibreOffice + fonts).
- Dépendances Go notables (`go.mod`) : `chromedp v0.14.2` (**épinglé**, voir plus bas), `labstack/echo v5`,
  `gotenberg/litho v0.0.22`, `mholt/archives`, `bluemonday` (assainissement HTML), `coreos/go-oidc`,
  OpenTelemetry (traces, métriques, logs), `shirou/gopsutil` (mémoire process), `testcontainers-go` +
  `cucumber/godog` (tests d'intégration).
- Épinglage révélateur, commenté dans `go.mod` : `chromedp v0.15.x` casse la pipeline de rendu en mode
  impression headless (rAF / ResizeObserver / IntersectionObserver ne se déclenchent plus → graphiques blancs,
  issue #1535). C'est la fragilité structurelle de la dépendance à Chromium : le comportement du moteur
  conditionne la sortie.

## Ce qui rend Gotenberg difficile à remplacer

- **Couverture fonctionnelle** : ~48 routes, 24 stages, une sémantique de champs très complète (pagination,
  marges, en-têtes/pieds HTML, cookies, `waitForExpression`, `failOn*`, sélections de pages type `odd,!1`).
- **Maturité opérationnelle** : limites mémoire par moteur, redémarrage automatique, healthcheck, OIDC,
  webhooks, OpenTelemetry, tests d'intégration Cucumber.
- **Contrat OpenAPI public** : les clients existants (PHP, .NET, Node, Python…) tapent sur ces routes.

Une réimplémentation crédible doit donc être **compatible à l'octet près sur le contrat** (routes, noms de
champs, en-têtes, codes d'erreur) tout en changeant l'intérieur : runtime, moteur PDF, gestion mémoire,
validation, observabilité. Voir `docs/07-parity-and-roadmap.md` pour la matrice de parité et l'ordre
d'implémentation.
