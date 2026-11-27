# 05 — Améliorations proposées pour gotenberg-rs

Objectif : **même contrat HTTP**, intérieur différent. Chaque amélioration répond à une limite identifiée
dans `docs/04-limits.md`. La colonne « état » décrit le code au 27/11/2026 (v0.1.0) : ✅ fait et testé,
🟡 partiel, ⬜ planifié. Le détail vérifiable est dans `docs/07-parity-and-roadmap.md`.

| # | Amélioration | Répond à | État v0.1 |
|---|---|---|---|
| 1 | Binaire unique statique, sans runtime à GC | limite 2, 14 | ✅ |
| 2 | Pipeline de stages typé + machine à états | limites 7, 9, 10 | ⬜ |
| 3 | Budget mémoire/disque **par requête** | limite 2 | 🟡 (corps + fichier) |
| 4 | File bornée, 429 immédiat + `Retry-After`, temps d'attente exposé | limite 3 | ⬜ (`Gotenberg-Queue-Time: 0`) |
| 5 | Erreurs structurées (RFC 9457) **et** texte compatible | limite 10 | ✅ |
| 6 | Annulation coopérative à la déconnexion du client | limite 3 | 🟡 (répertoire temporaire détruit à la fermeture) |
| 7 | Isolation Chromium par `BrowserContext` | limite 1 | ⬜ |
| 8 | Sécurité par défaut (SSRF, limites, corps) | limite 12 | 🟡 (`downloadFrom` filtré et épinglé, `file://` refusé, limites ; expansion ZIP à venir) |
| 9 | Sorties intermédiaires supprimées au fil de l'eau, réponse en flux | limite 2 | 🟡 (fichier unique ou ZIP servi en flux ; pas encore de stages) |
| 10 | Erreurs et logs vers **Sentry uniquement** (rétention 7 jours), pas de stack métrique | limite 13 | ⬜ |
| 11 | Ordre des fichiers explicite (`upload` par défaut) | limite 6 | ✅ |
| 12 | Cache optionnel par empreinte des entrées | limite 4 | ⬜ |
| 13 | Test de parité généré depuis l'OpenAPI | limite 15 | 🟡 (table des champs générée et testée ; lecture du YAML en CI à venir) |
| 14 | Moteur PDF 100 % Rust, fuzzé | limite 9 | ⬜ |
| 15 | Déploiement sans Docker obligatoire | limite 14 | ✅ |
| 16 | Rendu HTML/URL par **Obscura** par défaut (70 Mo, 30 Mo RAM) au lieu de Chromium | limite 14 | ⬜ |

## 1. Un binaire, zéro runtime

Gotenberg est une image Docker de plusieurs centaines de Mo avec un runtime Go à GC. Ici : un binaire
`musl` statique (via `x86_64-unknown-linux-musl`), plus les deux binaires externes que sont Chromium et
LibreOffice, **optionnels et détectés au démarrage**.

- Pas de GC : la mémoire rendue par une requête l'est immédiatement (RAII).
- Pas de `GOMEMLIMIT` à régler à la main.
- Le même binaire tourne en conteneur `scratch`/`distroless`, en VM, ou sur un poste de dev.

```
gotenberg-rs serve --api-port 3000
gotenberg-rs check      # vérifie chromium / soffice / polices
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

- Sémaphore par moteur, `capacity = max_queue_size` (`0` = non borné, comme Gotenberg).
- File pleine → **429** immédiat + `Retry-After: 1`, pas un 503 après 30 s.
- `Gotenberg-Queue-Time` (ms) dans la réponse : on sait enfin si le temps est parti en attente ou en calcul.
- Deux budgets distincts : `--api-queue-timeout` (défaut 60 s) et `--api-timeout` (défaut 30 s, **hors
  attente**). Le comportement Gotenberg reste obtenable avec `--api-timeout-includes-queue`.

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
(`CancellationToken`) : navigation Chromium interrompue, `soffice` tué, stage PDF arrêté entre deux pages,
fichiers temporaires supprimés par `Drop`. Gotenberg annule aussi (contexte Go), mais son budget global
partagé rend l'annulation partielle quand un autre client partageait le navigateur.

## 7. Isolation Chromium

- Un `BrowserContext` par requête : cookies, cache, permissions et `localStorage` jetés à la fin.
- Un seul navigateur chaud par worker (démarrage rapide), mais contextes étanches.
- `--chromium-max-contexts` par navigateur ; au-delà, un second navigateur est lancé, jamais un 503 global.
- Blocage des schémas non `http(s)` et des hôtes privés **par défaut** (voir #8).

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

- **Sentry** (`sentry` + `sentry-tracing`) capture les erreurs (panic, 5xx, échec de stage) et les logs
  `WARN`/`ERROR`, avec le `Gotenberg-Trace` comme tag et l'URL de requête comme contexte (jamais le contenu
  des fichiers ni les en-têtes d'authentification).
- Rétention **7 jours** : `--sentry-dsn`, `--sentry-environment`, `--sentry-release` ; la purge à 7 jours est
  un réglage du projet Sentry (self-hosted : cron de nettoyage), documentée dans `deploy/sentry.md`.
- Sans DSN, aucune télémétrie ne sort : le binaire ne téléphone pas.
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

Le README upstream commence par `docker run`. Ici : `cargo install --path .` ou un binaire téléchargé,
`gotenberg-rs serve`, et un `compose.yaml` fourni pour ceux qui veulent la parité d'exploitation. Chromium et
LibreOffice sont détectés (`--chromium-bin`, `--libreoffice-bin`, `PATH`) ; absents, leurs routes répondent
404 comme dans une variante d'image Gotenberg — le reste fonctionne.

## 16. Un renderer à 70 Mo : Obscura

Le vrai poids de Gotenberg, c'est Chromium : ~300 Mo de binaire, 200 Mo de RAM par navigateur, ~2 s de
démarrage. [Obscura](https://github.com/h4ckf0r0day/obscura) est un moteur de rendu écrit en Rust, exposé en
CDP, qui implémente `Page.printToPDF` et `Page.captureScreenshot` : ~70 Mo de binaire, ~30 Mo de RAM,
~85 ms par page, démarrage instantané, licence Apache-2.0.

`gotenberg-rs` l'utilise **par défaut** (`--renderer obscura`) : même protocole, donc le même code de
pilotage ; seul le binaire lancé change (`--renderer chrome` pour revenir à Chromium).

Ce qui est gagné : image plus légère, démarrage immédiat, empreinte mémoire compatible avec un petit VPS.
Ce qui est perdu : le CSS de longue traîne et le rendu des polices de la plateforme peuvent différer de
Chromium. D'où deux garde-fous :

- `--renderer chrome` documenté comme échappatoire, et `--renderer auto` qui bascule sur Chrome si Obscura
  est absent ;
- un test de parité visuelle optionnel (`--renderer-check`) qui compare les deux moteurs sur une page de
  référence et signale les écarts de nombre de pages et de taille de texte.

Pour les documents générés (Markdown, gabarits Typst/HTML contrôlés par l'application), cette différence est
sans conséquence : le contenu est maîtrisé. Pour un rendu de page web arbitraire, Chromium reste le moteur de
référence.

---

## Ce qu'on ne fera pas (assumé)

- **Réimplémenter LibreOffice ou un moteur de rendu.** On les pilote, on ne les réécrit pas. Obscura couvre
  le rendu HTML/CSS courant ; Chromium reste disponible pour la longue traîne CSS.
- **PDF/A garanti.** La conformité se prouve par un validateur (veraPDF), pas par un flag. On expose un
  validateur optionnel et on refuse de mentir : sans validateur, `remediate` renvoie `residual: null` et un
  avertissement, jamais un faux `0`.
- **Compatibilité des champs `native*` au-delà de la traduction en stages.** Les cas exotiques
  (LibreOffice `nativeQuality`, `nativeReduceImageResolution`) sont documentés comme non supportés plutôt
  qu'approximés.
