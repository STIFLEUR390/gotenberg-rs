# 05 — Améliorations proposées pour gotenberg-rs

Objectif : **même contrat HTTP**, intérieur différent. Chaque amélioration répond à une limite identifiée
dans `docs/04-limits.md`. La colonne « état » décrit le code au 21/12/2026 (v0.1.0) : ✅ fait et testé,
🟡 partiel, ⬜ planifié. Le détail vérifiable est dans `docs/07-parity-and-roadmap.md`.

| # | Amélioration | Répond à | État v0.1 |
|---|---|---|---|
| 1 | Binaire unique statique, sans runtime à GC | limite 2, 14 | ✅ |
| 2 | Pipeline de stages typé + machine à états | limites 7, 9, 10 | ✅ |
| 3 | Budget mémoire/disque **par requête** | limite 2 | 🟡 (corps + fichier + archive ; pas de budget mémoire process) |
| 4 | File bornée, 429 immédiat + `Retry-After`, temps d'attente exposé | limite 3 | ✅ (`--renderer-max-queue-size`, `--libreoffice-max-queue-size` ; `Gotenberg-Queue-Time: 0`) |
| 5 | Erreurs structurées (RFC 9457) **et** texte compatible | limite 10 | ✅ |
| 6 | Annulation coopérative à la déconnexion du client | limite 3 | 🟡 (renderer : `CancellationToken`, page/CDP fermés ; `soffice` tué ; temp supprimé ; stages PDF CPU non interrompus en cours de calcul) |
| 7 | Isolation du renderer par `BrowserContext` | limite 1 | ✅ (un contexte + une connexion CDP par requête, libérés au `Drop` ; redémarrage unique puis `503`) |
| 8 | Sécurité par défaut (SSRF, limites, corps) | limite 12 | ✅ (`downloadFrom` filtré/épinglé, `file://` refusé, limites, archives bornées ; `--allow-private-network` seulement si `--deny-private-ips=false`) |
| 9 | Sorties intermédiaires supprimées au fil de l'eau, réponse en flux | limite 2 | 🟡 (fichier unique ou ZIP servi en flux ; stages conservent leurs intermédiaires dans le temp de requête) |
| 10 | Erreurs et logs vers **Sentry uniquement** (rétention 7 jours), pas de stack métrique | limite 13 | ✅ |
| 11 | Ordre des fichiers explicite (`upload` par défaut) | limite 6 | ✅ |
| 12 | Cache optionnel par empreinte des entrées | limite 4 | ⬜ |
| 13 | Test de parité généré depuis l'OpenAPI | limite 15 | ✅ |
| 14 | Moteur PDF 100 % Rust, fuzzé | limite 9 | ✅ |
| 15 | Déploiement sans Docker obligatoire | limite 14 | ✅ |
| 16 | Rendu HTML/URL par **Obscura** seul (70 Mo, 30 Mo RAM), sans Chromium | limite 14 | ✅ (PDF raster, écarts dans `docs/06-rust-stack.md`) |

## 1. Un binaire, zéro runtime

Gotenberg est une image Docker de plusieurs centaines de Mo avec un runtime Go à GC. Ici : un binaire
`musl` statique (via `x86_64-unknown-linux-musl`), plus les moteurs externes **optionnels** : Obscura pour
le rendu, LibreOffice pour les documents bureautiques — détectés au démarrage, jamais téléchargés.

- Pas de GC : la mémoire rendue par une requête l'est immédiatement (RAII).
- Pas de `GOMEMLIMIT` à régler à la main.
- Le même binaire tourne en conteneur `scratch`/`distroless`, en VM, ou sur un poste de dev.

```
gotenberg-rs --api-port 3000          # ou l'alias `gotenberg-rs serve --api-port 3000`
gotenberg-rs --version                # version + commit + date de build
```

## 2. Un seul chemin, typé

Le contrat Gotenberg expose 24 stages en JSON libre **plus** des champs `native*` qui font la même chose
autrement, et valide les combinaisons à l'exécution. Ici :

```rust
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
enum Stage {
    Merge, Split { .. }, Select { .. }, // …
}
```

- Le décodage échoue **avant** tout travail, avec le champ fautif et la valeur reçue.
- Les règles d'ordre sont une **machine à états** (`StageKind` + `Phase`), testée unitairement : signer après
  un chiffrement est refusé à la compilation de la requête, pas au milieu du fichier.
- Un seul chemin d'exécution : pas de `native*` dupliqué. Les champs `native*` restent acceptés pour la
  compatibilité binaire et sont traduits en stages au décodage (une seule implémentation, deux syntaxes).

## 3. Budget par requête, pas par moteur

```rust
let budget = Budget { max_input_bytes, max_output_bytes, max_seconds };
```

- Les uploads sont écrits dans un répertoire temporaire (spool) au-delà d'un seuil mémoire : un fichier de
  200 Mo ne traverse pas le tas.
- Chaque requête réserve des octets ; le dépassement renvoie **413** avec le fichier et la limite.
- Le moteur reçoit un `CancellationToken` et un budget temps ; il n'y a plus de limite mémoire globale dont
  l'explosion tue les voisins.

## 4. File bornée, rejet immédiat

- Sémaphore par moteur, `capacity = --<moteur>-max-queue-size` (nombre de conversions simultanées ;
  `0` = non borné, comme Gotenberg).
- Slots pris → **429** immédiat + `Retry-After: 1`, pas un 503 après 30 s.
- Aucune attente : donc pas de `--api-queue-timeout` (il n'y aurait rien à borner) et
  `Gotenberg-Queue-Time` vaut `0` — une valeur vraie, pas un compteur d'attente déguisé. Le jour où une
  file avec attente existera, ce sont ces deux choses qu'il faudra ajouter ensemble.
- `--api-timeout` reste le budget de la conversion elle-même, sous-processus compris.

## 5. Erreurs structurées

Réponse par défaut : `application/problem+json` (RFC 9457), **et** le texte brut Gotenberg en `detail`, pour
que les clients existants qui affichent le corps ne cassent pas.

```json
{
  "type": "https://gotenberg.rs/problems/invalid-field",
  "title": "Invalid form field",
  "status": 400,
  "detail": "Invalid form data: form field 'stages[1].op' is invalid (got 'stamp', want …)",
  "field": "stages[1].op",
  "stage": { "index": 1, "op": "stamp" },
  "trace": "01J..."
}
```

En-tête de négociation : `Accept: text/plain` renvoie exactement le corps Gotenberg.

## 6. Annulation réelle

`axum` + `tokio`: la connexion fermée annule la future de handler. Toute la chaîne la propage
(`CancellationToken`) : navigation Obscura interrompue, `soffice` tué, stage PDF arrêté entre deux pages,
fichiers temporaires supprimés par `Drop`. Gotenberg annule aussi (contexte Go), mais son budget global
partagé rend l'annulation partielle quand un autre client partageait le navigateur.

## 7. Isolation du renderer

- Un `BrowserContext` et une connexion CDP par requête : cookies, cache, permissions et `localStorage`
  sont jetés à la fin, y compris par le `Drop` de la session si la requête est annulée.
- Un seul processus Obscura chaud (démarrage à la première requête), avec certes contextes étanches ;
  un processus mort est redémarré une fois, puis la requête répond `503`.
- Pas de `--renderer-max-contexts` en v0.1 : la borne est `--renderer-max-queue-size` (`0` = non borné,
  pleine ⇒ `429` + `Retry-After: 1`).
- Blocage des schémas non `http(s)` (validation explicite) et des hôtes privés **par défaut** :
  Obscura ne reçoit `--allow-private-network` que si `--deny-private-ips=false` (voir #8).

## 8. Sécurité par défaut

| Réglage | Gotenberg | gotenberg-rs |
|---|---|---|
| `deny-private-ips` (URL et `downloadFrom`) | `false` | **`true`** |
| limite de corps | aucune | **50 MB** |
| taille max par fichier | aucune | **25 MB** |
| profondeur/ratio ZIP | 10000 / 100 | idem, mais `ratio` **20** |
| authentification | off | off, mais Basic/OIDC prêts (feature) |
| timeout de conversion | 30 s tout compris | 30 s hors file |

Chaque réglage se remet à la valeur Gotenberg avec un flag explicite : la compatibilité est possible, elle
n'est plus le défaut.

## 9. Une seule matérialisation par étape

Gotenberg écrit le résultat d'un stage, le relit au stage suivant, puis `BuildOutputFile` recopie le tout
dans un ZIP (`pkg/modules/api/context.go:919`). Ici :

- un stage écrit son fichier, le suivant le reprend, et **le précédent est supprimé immédiatement** (pas de
  pic disque proportionnel au nombre de stages) ;
- un seul fichier de sortie est servi directement, sans recopie ;
- un ZIP est écrit une fois, en streaming, et servi par `ReaderStream` avec `Content-Length` connu ;
- `TempDir` supprime tout à la fin de la requête, y compris en cas d'annulation ou de panic.

## 10. Observabilité : Sentry seulement

Pas de stack OpenTelemetry / Prometheus / Grafana à exploiter. Un seul tuyau, celui de l'équipe :

- **Sentry** (`sentry` + `sentry-tracing`) capture un événement par **5xx reportable** (statut, titre
  stable, `detail`, tags `http.status` et `gotenberg.trace`) et les logs `WARN`/`ERROR` ; les panics
  passent aussi par `sentry-panic`. Les `4xx` et les **`501` ne partent pas** : `501` est l'état déclaré
  d'une route sans moteur, l'envoyer noierait les vraies pannes. Jamais le contenu des fichiers, le corps
  des requêtes, `Authorization` ou les cookies (`send_default_pii = false`).
- `--sentry-dsn`, `--sentry-environment`, `--sentry-release` (et leurs jumeaux d'environnement). Rétention
  **7 jours** visée : c'est un réglage serveur de Rustrak, pas du binaire — état réel et raison de ne pas
  y toucher dans `deploy/sentry.md` (Kanéo #33).
- Sans DSN, le client n'est jamais initialisé : le binaire ne téléphone pas.
- `/debug` reste un endpoint de diagnostic local (versions des moteurs, flags effectifs), pas un export de
  métriques.

Conséquence assumée : **pas de métriques de latence par stage, pas de traces distribuées**. Pour ce projet,
un log d'erreur lisible dans Sentry vaut mieux qu'un dashboard à maintenir.

`RUST_LOG=info` pour la console, `RUST_LOG=sentry=off` pour couper même avec un DSN.

## 11. Ordre des fichiers explicite

Les stages reçoivent les fichiers dans l'**ordre d'upload** par défaut. Pour retrouver Gotenberg :
`Gotenberg-File-Order: alnum` (ou `--file-order=alnum`). L'ordre effectif est renvoyé dans
`Gotenberg-File-Order-Applied` pour lever toute ambiguïté sur un merge.

## 12. Cache optionnel (planifié)

`--cache-dir` + `--cache-ttl` : clé = BLAKE3(route + champs normalisés + contenus d'entrée). Deux
conversions identiques (même facture régénérée chaque nuit) ne coûtent plus rien. Désactivé par défaut, et
jamais activé sur une route authentifiée sans namespace de tenant.

## 13. Parité vérifiée par test

`docs/reference/openapi-gotenberg-9.yaml` est versionné. Un test lit le YAML et vérifie que :

- chaque `path` + `method` qu'on prétend supporter existe **et** que ses champs obligatoires sont acceptés ;
- aucun champ documenté n'est refusé silencieusement (warning au démarrage, échec en CI pour les routes
  marquées `supported`).

La dérive devient une erreur de build, pas une découverte en production.

## 14. Moteur PDF en Rust

`lopdf` (pur Rust, aucune dépendance C) au lieu de litho : pas d'UB possible dans un parseur qui avale des
PDF hostiles, `cargo fuzz` sur les entrées, et des limites dures (octets par stream, pixels par image)
appliquées par défaut. Les opérations exotiques (PDF/A, signature) passent par des crates dédiées ou des
moteurs externes optionnels, jamais par un binaire non fuzzé appelé avec un chemin contrôlé par le client.

## 15. Sans Docker

Le README upstream commence par `docker run`. Ici : `cargo install --path .` ou le binaire statique, et un
`compose.yaml` fourni pour ceux qui veulent la parité d'exploitation. Obscura et LibreOffice sont détectés
(`--renderer-bin`, `--libreoffice-bin`, `PATH`) ; absents, leurs routes répondent 404 comme dans une variante
d'image Gotenberg — le reste fonctionne, et rien n'est téléchargé au démarrage.

## 16. Un renderer à 70 Mo : Obscura

Le vrai poids de Gotenberg, c'est Chromium : ~300 Mo de binaire, 200 Mo de RAM par navigateur, ~2 s de
démarrage. [Obscura](https://github.com/h4ckf0r0day/obscura) est un moteur de rendu écrit en Rust, exposé en
CDP, qui implémente `Page.printToPDF` et `Page.captureScreenshot` : ~70 Mo de binaire, ~30 Mo de RAM,
~85 ms par page, démarrage instantané, licence Apache-2.0.

`gotenberg-rs` l'utilise **et c'est le seul moteur** (`--renderer obscura`, ou `none` qui fait répondre 404
aux routes de rendu). Il n'y a **pas de Chromium**, ni en option, ni en secours : pas de binaire de 300 Mo, pas
de flag `--renderer chrome`, pas de `--chromium-*`, aucune dépendance à un Chrome installé.

Ce qui est gagné : image plus légère, démarrage immédiat, empreinte mémoire compatible avec un petit VPS,
et une seule implémentation de rendu à tester.

Ce qui est perdu : le CSS de longue traîne et le rendu des polices de la plateforme peuvent différer de
Chromium. La règle est explicite (voir `docs/06-rust-stack.md`) :

1. **réécrire** ce qui a un équivalent dans le sous-ensemble d'Obscura (propriétés préfixées, `float`/`flex`
   anciens, unités absolues et viewport dynamiques, `@page` partiels, `clip: rect(...)`) via une feuille de
   compatibilité appliquée avant impression au HTML/Markdown téléversé ;
2. **assumer** ce qui n'a pas d'équivalent, après vérification contre **Obscura 0.2.9** : `mix-blend-mode` et
   `backdrop-filter` ignorés, `subgrid` limité aux colonnes pleine largeur, requêtes de conteneur `style(...)`
   ignorées ; les polices variables, `@container` de taille et `@font-face` distant fonctionnent (repli sur la
   pile `font-family` si la police échoue). Le tableau complet est dans `docs/06-rust-stack.md` ; le rendu
   n'est pas présenté comme fidèle à Chromium, et aucun statut ne prétend le contraire.

Pour les documents générés (Markdown, gabarits Typst/HTML contrôlés par l'application), cette différence est
sans conséquence : le contenu est maîtrisé. Pour une page web arbitraire, le contrat reste le même (mêmes
routes, mêmes champs), seule la fidélité visuelle change — et elle est documentée.

---

## Ce qu'on ne fera pas (assumé)

- **Réimplémenter LibreOffice ou un moteur de rendu.** On les pilote, on ne les réécrit pas. Obscura couvre
  le rendu HTML/CSS courant ; ce qu'il ne sait pas rendre est réécrit par la passe de compatibilité ou
  documenté comme écart assumé, jamais délégué à Chromium.
- **PDF/A garanti.** La conformité se prouve par un validateur (veraPDF), pas par un flag. On expose un
  validateur optionnel et on refuse de mentir : sans validateur, `remediate` renvoie `residual: null` et un
  avertissement, jamais un faux `0`.
- **Compatibilité des champs `native*` au-delà de la traduction en stages.** Les cas exotiques
  (LibreOffice `nativeQuality`, `nativeReduceImageResolution`) sont documentés comme non supportés plutôt
  qu'approximés.
