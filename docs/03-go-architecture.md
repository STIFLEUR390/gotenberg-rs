# 03 — Architecture du code Go de Gotenberg 9

Lecture du dépôt `/home/herold/Projects/tauri/gotenberg` (commit `153339ad`). Les chemins cités sont réels ;
les numéros de ligne pointent les endroits vérifiés.

## Arborescence

```
cmd/gotenberg/main.go            point d'entrée : parse les flags, construit le contexte, démarre
pkg/gotenberg/                   le framework applicatif (pas l'API HTTP)
  modules.go                     interfaces Module / Provisioner / Validator / App / Ingress / Reporter
  startup.go                     bannière + résumé de démarrage (un rapport par module)
  supervisor.go                  supervision des modules
  gc.go, memory.go               collecte, suivi mémoire
  shutdown.go                    arrêt gracieux
  proxy.go, outbound.go, allowlist.go, pattern.go   filtrage des requêtes sortantes (SSRF)
  flags.go, env.go               flags globaux + variables d'environnement
pkg/modules/api/                 le serveur HTTP et son contexte de requête
pkg/modules/chromium/            moteur Chromium (chromedp)
pkg/modules/libreoffice/         module LibreOffice (pilotage de `lok`)
pkg/modules/libreoffice/api/     client du process LibreOffice (démarrage, mémoire, proxy)
pkg/modules/pdf/                 les 24 stages PDF (au-dessus de litho)
pkg/modules/webhook/             livraison webhook
pkg/standard/imports.go          blank-imports des modules standard → enregistrement
test/                            tests Cucumber (godog) + testcontainers
```

## Cycle de démarrage (`cmd/gotenberg.go`)

Les trois binaires (`gotenberg`, `gotenberg-chromium`, `gotenberg-libreoffice`) partagent `Run()` et ne
diffèrent que par le paquet `pkg/standard/<variante>` importé à blanc.

| Étape | Ligne | Détail |
|---|---|---|
| Flags racine | `cmd/gotenberg.go:29-33` | `gotenberg-hide-banner`, `gotenberg-graceful-shutdown-duration` (30 s), `gotenberg-build-debug-data` |
| Fusion des flags | `cmd/gotenberg.go:42-45` | `for _, desc := range GetModuleDescriptors() { fs.AddFlagSet(desc.FlagSet) }` — un seul namespace, pas de sous-commandes |
| Parsing + env | `cmd/gotenberg.go:48,56` | `fs.Parse(os.Args[1:])` puis `ApplyEnvOverrides(fs)` : **l'environnement écrase la CLI** |
| Provisioning | `cmd/gotenberg.go:100-104` | `NewContext(flags, descriptors)` puis `ctx.Modules(new(App))` — le graphe est obtenu par assertion d'interface |
| Démarrage | `cmd/gotenberg.go:110-125` | `errgroup` : tous les `App.Start()` en parallèle |
| Arrêt | `cmd/gotenberg.go:151-181` | SIGINT/SIGTERM → `context.WithTimeout(gracefulShutdownDuration)` ; 2e SIGINT annule ; `StopApps` |

`/health` est enregistré **hors authentification** (`pkg/modules/api/api.go:763-766`), en `GET` et `HEAD`,
avec un `http.TimeoutHandler` ; le démarrage n'est pas considéré terminé avant que tous les modules soient
`Ready` (`--api-start-timeout`, 30 s).

### Fichiers, mémoire, GC

- `pkg/gotenberg/fs.go:43-86` : répertoire de travail, `NewDirPath()` par UUID, `MkdirAll()`.
- Un répertoire par requête (`pkg/modules/api/context.go:250-345`), détruit par le `cancel()` du contexte.
  Les fichiers y sont écrits sous un nom **UUID + extension** (`context.go:719`) et les noms d'origine
  deviennent des **symlinks** — détail important pour un portage : les stages référencent des noms d'upload,
  pas des chemins.
- `pkg/gotenberg/gc.go:15` : `GarbageCollect(...)` nettoie les résidus de profils Chromium et LibreOffice
  laissés dans `/tmp`.
- `pkg/gotenberg/memory.go` : `MemoryWatchInterval = 100ms` (`:24`), `ProcessTreeMemory(pid)` (`:33`, somme
  des RSS de l'arbre), `WatchMemory` (`:137`) — **Linux uniquement**, lit `/proc`.

### Sorties HTTP

`pkg/modules/api/middlewares.go:524-594` : après le handler, `ErrAsyncProcess` ⇒ **204** (webhook),
`ErrNoOutputFile` ⇒ corps vide, sinon `BuildOutputFile()` + en-têtes + `c.File(path)`. Un client qui
abandonne produit un statut **499** non standard (`middlewares.go:75-87`).

### Filtrage sortant, trois couches

1. `pkg/gotenberg/outbound.go` : décision par URL (allow/deny regex, résolution puis vérification d'IP),
   avec `Pinned []netip.Addr` pour empêcher le **DNS rebinding** (l'IP validée est celle utilisée pour
   connecter). Schémas vérifiés : `http|https|ws|wss` ; `data:`/`blob:`/`file:` ne passent que par la regex.
2. `pkg/gotenberg/proxy.go` : un proxy local que Chromium et LibreOffice utilisent, `CONNECT` filtré,
   `maxConcurrentTunnels = 512`, `spliceIdleTimeout = 2 min`.
3. `pkg/gotenberg/allowlist.go` : audit statique des motifs (regex qui ouvrent un hôte entier, caractères
   traversants `@?#`) — **avertissement seulement**.

---

## Le framework : des modules, pas des packages

`pkg/gotenberg/modules.go:22` définit le contrat minimal :

```go
type Module interface {
    Descriptor() ModuleDescriptor
}

type ModuleDescriptor struct {
    ID      string                      // identifiant snake_case
    FlagSet *flag.FlagSet               // flags propres au module
    New     func() Module               // constructeur
}
```

Puis des interfaces optionnelles, détectées par type assertion :

| Interface | Rôle |
|---|---|
| `Provisioner` (`Provision(*Context) error`) | lit les flags / l'environnement, prépare le module |
| `Validator` (`Validate() error`) | vérifie la cohérence après provisionnement |
| `App` (`Start()`, `Stop(ctx)`) | démarre / arrête une ressource (navigateur, process LibreOffice, serveur HTTP) |
| `Ingress` (`App` + `Ingress()`) | reçoit les requêtes ; **arrêté en premier** pour laisser finir le travail en cours |
| `Reporter` (`Report()`) | ligne du résumé de démarrage |

Le cycle de vie est donc : `Provision` → `Validate` → `Start` → (service) → `Stop`, chaque étape parcourant
tous les modules triés par ID (`pkg/gotenberg/sort.go`). Un module obtient ses pairs via le `Context`
(`ctx.Modules(...)`), ce qui donne un petit conteneur d'injection à la main.

Les modules standard s'enregistrent par effet de bord, dans `pkg/standard/imports.go` :

```go
_ "github.com/gotenberg/gotenberg/v9/pkg/modules/api"
_ "github.com/gotenberg/gotenberg/v9/pkg/modules/chromium"
_ "github.com/gotenberg/gotenberg/v9/pkg/modules/libreoffice"
_ "github.com/gotenberg/gotenberg/v9/pkg/modules/libreoffice/api"
_ "github.com/gotenberg/gotenberg/v9/pkg/modules/pdf"
_ "github.com/gotenberg/gotenberg/v9/pkg/modules/webhook"
```

C'est ce qui rend les « variantes d'image » possibles : on ne compile pas le même jeu d'imports (ou on
désactive le module), et les routes du moteur absent n'existent tout simplement pas.

## Le serveur HTTP

`pkg/modules/api/api.go` : Echo v5, avec des middlewares empilés — authentification (Basic / OIDC),
`--api-body-limit`, timeout, corrélation (`Gotenberg-Trace`), télémétrie, recovery.

Les routes ne sont pas déclarées dans un routeur central : chaque module déclare des `api.Route`

```go
type Route struct {
    Method      string
    Path        string
    IsMultipart bool
    Handler     func(c *echo.Context) error
}
```

que le module `api` enregistre au démarrage. Exemple, `pkg/modules/pdf/routes.go:18` :

```go
func pipeRoute(processor *Processor) api.Route {
    return api.Route{
        Method:      http.MethodPost,
        Path:        "/forms/pdf/pipe",
        IsMultipart: true,
        Handler: func(c *echo.Context) error { /* lit `stages`, exécute */ },
    }
}
```

`stageRoute(processor, op)` fait la même chose pour `/forms/pdf/<op>`, en lisant les options du stage dans des
champs de formulaire plats. Les deux convergent vers `runStages(...)` — il n'y a donc **qu'un** exécuteur de
stages, ce qui est une bonne décision à conserver.

### Contexte de requête et sortie

`pkg/modules/api/context.go` porte tout l'état d'une requête : répertoire temporaire, chemins de sortie,
en-têtes de sortie, annulation, budget de lecture. La sortie est matérialisée **sur disque** :

```go
// pkg/modules/api/context.go:919
func (ctx *Context) BuildOutputFile() (string, error) {
    if len(ctx.outputPaths) == 1 { return ctx.outputPaths[0], nil }
    // sinon : archives.Zip{}.Archive(...) vers un .zip temporaire
}
```

puis `pkg/modules/api/middlewares.go:575-586` fait `c.File(outputPath)` : le corps est servi depuis le
fichier. Conséquence : pas de réponse en mémoire, mais un **double passage disque** (moteur → fichier →
socket) et un nom de ZIP calculé après coup.

### Erreurs

`pkg/modules/api/errors.go` + `pkg/modules/pdf/errors.go` : des sentinelles (`ErrNoInvoiceAttachment`, …)
mappées en statut HTTP, rendues en `text/plain`. C'est simple, testable, et c'est précisément ce que
`docs/05-improvements.md` remplace par du JSON typé tout en gardant le texte.

## Les trois moteurs

### Chromium (`pkg/modules/chromium`)

- Pilotage par `chromedp` (CDP), version épinglée dans `go.mod`.
- Flags `--chromium-*` : `--chromium-max-queue-size` (`chromium.go:626`), `--chromium-max-memory`,
  `--chromium-start-timeout`, `--chromium-restart-after`, `--chromium-auto-start`, `--chromium-deny-private-ips`…
- File : la capacité vient du flag, et le dépassement produit `ErrMaximumQueueSizeExceeded`
  (`chromium.go:1014`) → **429**.
- Mémoire : un surveillant mesure le RSS de Chromium pendant les conversions ; au-delà, il **redémarre le
  navigateur** et toutes les conversions en vol échouent en 503. C'est le défaut structurel décrit dans
  `docs/04-limits.md` §1.

### LibreOffice (`pkg/modules/libreoffice` + `libreoffice/api`)

- `lok` (LibreOfficeKit) est un process persistant, démarré à la demande (`--libreoffice-start-timeout`,
  `libreoffice/api/libreoffice.go:396`), avec un profil jetable.
- `--libreoffice-max-memory` est vérifié pendant la conversion ; dépassement → kill + **422**
  (`libreoffice/api/libreoffice.go:546`).
- `--libreoffice-disable-routes`, `--libreoffice-enable-macros`, proxy d'environnement… : une quinzaine de
  flags pour un binaire qu'on ne contrôle pas.

### PDF (`pkg/modules/pdf`)

Découpage net, à imiter :

| Fichier | Rôle |
|---|---|
| `stage_types.go` | les types de stages (un struct par op, champs `*string`/`*bool` pour distinguer absent de zéro) |
| `stages.go` | décodage du JSON `stages`, validation, **règles d'ordre** |
| `executor.go` | exécution séquentielle, un stage après l'autre, sur des fichiers |
| `edits.go` | opérations d'édition (merge, split, stamps, optimize, remediate…) |
| `extract.go`, `text.go`, `render.go` | extractions et rendu |
| `concurrency.go` | `--pdf-max-concurrency` : parallélisme **entre documents d'une même requête** |
| `formdata.go` | lecture des champs de formulaire d'un stage mono-route |
| `errors.go` | mapping des erreurs litho → statut HTTP |

Le point clé : `executor.go` traite `[]document` (chemins de fichiers), pas des buffers. Chaque stage écrit
un nouveau fichier ; le suivant le relit. C'est lent (I/O) mais robuste et sans pic mémoire — la même
approche est reprise côté Rust, avec `lopdf` à la place de litho.

## Supervision, mémoire, arrêt

- `pkg/gotenberg/supervisor.go` : redémarrage des modules `App` en échec.
- `pkg/gotenberg/gc.go` + `memory.go` : nettoyage périodique, lecture de la mémoire du process.
- `pkg/gotenberg/shutdown.go` : `Ingress` arrêté en premier, puis les moteurs, avec un délai.
- `pkg/gotenberg/proxy.go` / `outbound.go` / `allowlist.go` : un intercepteur de `http.Client` commun, qui
  applique la liste d'autorisation, les motifs d'URL et le refus d'IP privées — pour Chromium, LibreOffice,
  `downloadFrom` et les webhooks.

## Tests

`test/` contient des features Cucumber (`godog`) et des tests d'intégration par `testcontainers-go` : les
scénarios montent l'image et vérifient les routes de bout en bout. C'est solide, mais lent, et indissociable
de Docker.

## Traduction vers la cible Rust

| Concept Go | Équivalent Rust retenu |
|---|---|
| `Module` + `Descriptor` + interfaces optionnelles | `trait Engine`, `trait Stage` ; modules activés par `#[cfg(feature)]`, ordre explicite dans `main` |
| `api.Route` enregistrée par module | routes axum construites par `Router::merge` dans chaque module |
| `*Context` de requête (temp dir, outputs, cancel) | `RequestCtx` : `TempDir`, `Vec<Output>`, `CancellationToken`, `Budget` |
| `BuildOutputFile` + `c.File` | `Output` enum (Single/Archive) + corps `ReaderStream` sur fichier |
| erreurs sentinelles + `text/plain` | `AppError` (thiserror) → `IntoResponse` : `application/problem+json` + champ `detail` texte Gotenberg |
| file par moteur (`--chromium-max-queue-size`) | `tokio::sync::Semaphore` par moteur + `Retry-After` |
| `--*-max-memory` (surveillance RSS) | budget par requête + limite de contexte navigateur (pas de kill global) |
| `stages.go` (validation + ordre) | `Stage` enum (serde taggé) + machine à états `Phase` testée unitairement |
| `--pdf-max-concurrency` | `--pdf-max-concurrency` conservé, implémenté par `buffer_unordered` |
| Cucumber + testcontainers | `tests/` d'intégration axum + `cargo fuzz` sur le parseur PDF |

Ce que je ne copie pas : le système de modules par effet de bord (implicite, difficile à suivre), la double
implémentation `native*` / stages, et la supervision qui tue un moteur partagé.
