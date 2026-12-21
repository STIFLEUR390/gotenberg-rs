# AGENTS.md

Instructions for coding agents working in this repository. Loaded from the workspace root; nested
`AGENTS.md` files (e.g. `src/pdf/AGENTS.md`) override these rules for their subtree.

## What this project is

`gotenberg-rs` is a document-to-PDF engine in Rust that exposes a **Gotenberg 9 compatible HTTP API**.
Drop-in means routes, form field names, headers and error text keep working for existing clients.

Status (v0.1.0): the HTTP surface and its socle work — multipart contract, error model, auth,
`downloadFrom`, output naming, CLI/env, graceful shutdown. Office converts in-process (`office2pdf`)
or through optional `soffice`; the `lopdf` PDF engine covers pages, structural stages, attachments,
bookmarks, text, `pipe`, metadata, encryption, stamps and flow stages. The HTML/URL renderer is
**Obscura 0.2.9 over raw CDP** (no Chromium): convert/screenshot HTML, Markdown and URL, per-request
`BrowserContext`, cancellation, queue and restart. Its PDF is raster; remaining PDF routes/options and
Obscura options without an equivalent answer `501` with a typed problem document.
`docs/07-parity-and-roadmap.md` is the per-line inventory, each line naming the test that proves it.

## Honesty rule (hard)

Never document a feature as working before it is implemented and tested. Out of scope ⇒ typed `501`,
never a silent degradation. README, `docs/` and `--help` describe the code as it is today. A behaviour
change updates in the same commit: `docs/02` (contract), `docs/07` (inventory), README if user-facing.

## Commands

```bash
cargo fmt --all                                   # before every commit
cargo clippy --all-targets -- -D warnings         # must stay clean
cargo test                                        # unit + HTTP contract + one process test
cargo test api::request                           # one test module
cargo test --test http a_body_over_the_limit      # one integration test
cargo deny check                                  # deny.toml: advisories, bans, licenses, sources
cargo fuzz run pages_parse fuzz/corpus/pages_parse
cargo build --release --target x86_64-unknown-linux-musl
OBSCURA_BIN=/path/to/obscura cargo test        # also runs the real renderer and golden HTML tests
CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=1 cargo test  # memory-cgroup-safe link/test builds
```

The musl build needs a C toolchain for musl: `sudo apt install musl-tools` (`aws-lc-sys` and `ring`
compile C). Without it the link fails with `failed to find tool "x86_64-linux-musl-gcc"`.

CI on `main` and pull requests lives in `.github/workflows/ci.yml`: fmt, clippy `-D warnings`, tests,
`cargo deny`, fuzz targets compilation, and musl release builds for `x86_64` and `aarch64`.
`.github/workflows/release.yml` remains the tag-triggered release. There is still no nextest.

## Layout

```
src/main.rs         binary: tracing init, Config::load, server::run
src/config.rs       clap flags + mandatory manual env twins (see Rust conventions)
src/error.rs        thiserror Error -> problem+json / text-plain
src/server.rs       bind, serve, bounded SIGTERM/SIGINT drain
src/api/mod.rs      router(), the single form handler, the private `engines` stub
src/api/routes.rs   GENERATED table: 43 form routes with fields and required ones
src/api/request.rs  multipart -> Job (uploads on disk, temp dir owned by Job)
src/api/download.rs downloadFrom + SSRF guard
src/api/output.rs   one file as is vs one ZIP, Content-Disposition
src/api/system.rs   /, /health, /version, /debug
src/api/queue.rs    bounded per-engine slots: full ⇒ 429 + Retry-After, never a silent wait
src/engines/        engine seam: `Engines::convert` dispatches on the route, `501` otherwise
src/engines/office.rs       built-in OOXML → PDF via office2pdf (docx/xlsx/pptx)
src/engines/libreoffice.rs  soffice subprocess when configured: throwaway profile, timeout, kill_on_drop
src/engines/pdf.rs          lopdf engine: implemented PDF routes, page assembly, attachments, text
src/engines/pdf/pages.rs    Gotenberg-compatible page selection grammar + typed errors
src/engines/pdf/ops.rs      insert, metadata, optimize, encrypt/decrypt, detach
src/engines/pdf/stamps.rs   stamp-text/image/pdf placement and drawing
src/engines/pdf/pipe.rs     typed stages, order validation and stage executor
src/engines/renderer.rs     `HtmlRenderer` trait + `RenderCapabilities` (dispatch and `/health`)
src/engines/obscura.rs      raw CDP client, lazy Obscura process, per-request BrowserContext, PDF/screenshot options
src/engines/markdown.rs     restricted Go-template subset + pulldown-cmark + ammonia sanitization
src/engines/css.rs          CSS compatibility pass before print (HTML in → HTML out)
tests/engines.rs    LibreOffice via a fake `soffice` script, queue, archives, allow/deny lists
tests/renderer.rs   renderer validation, fake CDP (queue/restart/cancel), real Obscura gated by `OBSCURA_BIN`
tests/pdf.rs        PDF engine routes through Router::oneshot (synthetic PDFs, no fixture)
tests/parity.rs     OpenAPI parity, status codes/headers, golden corpus
tests/corpus/       golden fixtures (sample.pdf, sample.docx, sample.html, expected.json)
tests/http.rs       contract tests through Router::oneshot (no server, no port)
tests/shutdown.rs   spawns the real binary: env precedence, SIGTERM exit 0
fuzz/               cargo-fuzz targets: pages_parse, pdf_parse
deny.toml           cargo-deny policy
deploy/             Dockerfile (scratch) + compose.yaml
docs/               01-04 Gotenberg study, 02 contract, 05/06 design, 07 what runs (French)
docs/reference/     vendored Gotenberg 9 OpenAPI, source of truth for the surface
```

## How a request flows

`router()` → middleware (`observe` headers+log → `timeout` → `auth`) → `handle` → `request::parse` →
`request::expand_archives` → `Job::apply_file_order` → `download::extend` →
`AppState.engines.convert(&job, &config, CancellationToken)` → `output::respond`. The token is cancelled
when the handler future drops (timeout or client disconnect); `Obscura` selects on it and closes the CDP
connection/context (`Cdp::Drop` spawns best-effort dispose). `convert` render routes hand the raster PDF to
the same PDF `pipe` executor when `stages` is present.

- To implement an engine, add it to `src/engines/` and dispatch on `job.route.path` in
  `Engines::convert`; nothing else in the request chain changes. Unbuilt engines answer `501`.
- Uploads live under `Job.temp` (a `TempDir`). `output::respond` keeps it alive through the response
  body, so intermediates are deleted when the body is dropped — cancellation included. Do not
  "simplify" that away.
- Errors are rendered by `error::response(&error, &headers)` so `Accept: text/plain` is honoured;
  returning `Err` straight from a handler always yields the JSON form.
- Adding a route or a field: edit the table in `src/api/routes.rs` (extracted from the YAML's
  `properties`/`required`; no generator script is committed, diff against the spec), then `docs/02`,
  then a case in `tests/http.rs`. The unit test there pins 43 routes and checks every `required`
  field is accepted.

## Rust conventions

- Edition 2024, `axum` + `tokio`. Two dependency gotchas: `axum` needs its `multipart` feature, and
  `reqwest` 0.13 uses feature `rustls` (0.12's `rustls-tls` does not exist). `sentry` and
  `sentry-tracing` are real dependencies (DSN from `SENTRY_DSN`/`--sentry-dsn`, never in the repo);
  `lopdf` is the partial PDF engine; `async-tungstenite` + `futures-util` are the raw CDP WebSocket
  client (**not** `chromiumoxide`, which OOM-killed under this cgroup); `regex` scopes
  `extraHttpHeaders`; `pulldown-cmark` and `ammonia` implement Markdown. A new dependency gets one line
  in `docs/06` saying why the existing crates cannot do the job.
- No `unwrap`/`expect`/`unreachable!`/`panic!` on the request path: every failure is a typed `Error`
  mapped to a status code. Panics are caught by `CatchPanicLayer` and become `500`.
- CPU-bound work (ZIP, PDF) runs in `spawn_blocking`, never on the async reactor.
- Config: clap `env` is deliberately **not** used — clap would let the flag win, while Gotenberg (and
  this project) let the environment override it. Every new flag needs a line in `Config::apply_env()`
  using the same parser as the flag. `tests/shutdown.rs` proves the precedence on the real binary.
- Errors: `thiserror` enum in `src/error.rs`; `detail` keeps the Gotenberg wording verbatim, the status
  comes from `Error::status()`.
- Observability: Sentry only, never metrics. `error::response` reports a 5xx once (`should_report`);
  `501` must **never** be reported — it is the declared state of an unbuilt engine, and reporting it
  would bury real failures. Logs reach Sentry only at `WARN`/`ERROR`, and no request body, file content
  or `Authorization` header is ever attached. Details: `deploy/sentry.md`.

## Compatibility invariants

- Route prefix `/forms/chromium/*` is the contract even though no Chromium exists; the renderer is
  **Obscura only**. No Chromium binary, flag, dependency or fallback is ever added. CSS Obscura cannot
  render is rewritten by the compatibility pass or listed as an accepted difference in `docs/06` —
  never a silent fallback, and no response claims Chromium fidelity.
- Unknown form fields ⇒ `400`; a missing required field ⇒ `400` naming it. `files`, `archives` and
  `downloadFrom` are interchangeable inputs.
- Headers are part of the contract: `Gotenberg-Trace`, `Gotenberg-Version`, `Gotenberg-Queue-Time`,
  `Gotenberg-File-Order`, `Gotenberg-File-Order-Applied`, `Gotenberg-Output-Filename`.
- `/`, `/health` and `/version` stay public when auth is on, and `Gotenberg-Version` is omitted from
  `401`/`404`/`405` in that case. Both are deliberate, not bugs.
- `/health` reports `pdf` as `lopdf (partial)`, `obscura` as `obscura` when the binary was found and
  otherwise `not-implemented` (also when `--renderer none`), and `Gotenberg-Queue-Time` is `0`: keep
  those truthful, do not make them look ready.
- Obscura PDFs are raster (no text layer). Unsupported documented fields return typed `501` naming the
  field: `header.html`/`footer.html`, `preferCssPageSize`, `nativeTaggedPdf`, `nativeBookmarks`,
  `omitBackground` on `convert`, non-native `emulatedMediaType`, unsupported `emulatedMediaFeatures`.
  CSS compatibility runs on uploaded HTML/Markdown (not on remote `url` pages); accepted gaps are in
  `docs/06-rust-stack.md` (verified against Obscura 0.2.9). Renderer absent ⇒ `404` on `/forms/chromium/*`.
- Page numbering: split is zero-based (`<name>_0.pdf`), render is one-based (`<name>_1.png`).
- Implemented PDF routes return `200`; unbuilt engines, routes and documented options stay typed
  `501`. The `problem+json` default, upload-order files and no Chromium are the documented
  deviations at the end of `docs/02`. Changing one means changing that table.

## Security invariants (never relax silently)

- `--deny-private-ips` is on by default; every outbound hop is resolved and pinned (anti-DNS-rebinding),
  redirects are followed by hand for that reason. `file://` and non-`http(s)` schemes are refused.
- One file per name: a duplicate filename is suffixed, never overwritten.
- Budgets are checked while reading, before any work: body size, size per file, text field size, and
  later ZIP ratio, page count, image pixels, LibreOffice wall time. Missing budget ⇒ typed
  `413`/`422`, never an OOM.
- **Image budget: 200 MB**, enforced in both workflows (the image is the static binary plus a CA
  bundle). Adding a dependency that pushes the release binary past it is a refusal, not a
  discussion: `office2pdf` is wired in and puts the binary around 93 MB, LibreOffice does not (~500 MB)
  and stays an optional external binary behind `--libreoffice-bin`.
- A client disconnect cancels the work: close the CDP context/connection, kill `soffice`, delete the
  temp directory. No orphaned Obscura or `soffice`. Each render request gets its own `BrowserContext`
  (cookies/cache/`localStorage` isolated); the shared Obscura process is killed on drop.
- `url` routes accept only `http://`/`https://`; `file://` and other schemes are `400`. Obscura gets
  `--allow-private-network` only when `--deny-private-ips=false`.

## Testing

- `tests/http.rs` is the contract suite: build bodies with its `multipart()` helper, send them through
  `Router::oneshot`, assert status + headers + body. No server, no port, no network — except the two
  `downloadFrom` tests that start a local listener on `127.0.0.1:0`.
- `tests/shutdown.rs` is the only test that touches the OS: free-port helper, `kill -TERM`, reads
  `CARGO_BIN_EXE_gotenberg-rs`. It checks env precedence, the `serve` alias, drain of an in-flight
  conversion and immediate exit on a second signal. Keep it fast; it waits on process exit.
- `tests/parity.rs` reads the vendored OpenAPI and generates the field/required/unknown-field checks,
  maps every error status code, checks contract headers and runs the golden corpus in `tests/corpus/`
  (PDF, DOCX, HTML: status, headers, page count, HTML page `MediaBox` + raster image). The real HTML
  render runs when `OBSCURA_BIN` or `obscura` on `PATH` is available; without it the test expects the
  documented `404`.
- `tests/renderer.rs` covers option validation before startup, fake-renderer queue (`429`), dead-renderer
  restart once then `503`, cancellation (`Target.disposeBrowserContext` + WS close observed on a fake CDP
  server), plus real Obscura convert/screenshot/URL/isolation/failOn tests gated on `OBSCURA_BIN`/`PATH`.
- `fuzz/` holds the `cargo-fuzz` targets (`pages_parse`, `pdf_parse`); `deny.toml` is the cargo-deny
  policy (known transitive ignores carry a reason and expiry).
- LibreOffice is tested through a fake `soffice` shell script passed with `--libreoffice-bin`
  (`tests/engines.rs`): never require the real binary, and never claim the image has it. The built-in
  `office2pdf` path is tested with a DOCX assembled in the test (no fixture, no network).
- PDF routes are tested with synthetic PDFs built by `lopdf` in `tests/pdf.rs` (no fixture, no
  network); page grammar cases live in `src/engines/pdf/pages.rs`.
- A behaviour change without a test is an incomplete change.

## Packaging

- `deploy/Dockerfile` is a musl build stage then `scratch`, and **`docker` is not installed in this
  environment**: the image has never been built here. Say so instead of claiming it works.
- The scratch image must keep two things: a writable `/tmp` (one `TempDir` per request) and the CA
  bundle at `/etc/ssl/certs/ca-certificates.crt` (`rustls-native-certs` reads it for `downloadFrom`).

## Git

- Conventional commits, English, imperative: `feat(pdf): implement split stage`,
  `fix(api): return 409 on unknown file id`, `docs: record Obscura launch flags`.
- Code, tests and comments in English; `docs/` prose is French; README is English. Match the file you
  are editing.
- One logical change per commit; fmt + clippy + test green before committing.
- Never commit `target/`, temp files, PDFs produced by tests, or secrets. Never commit DSNs.

## Task tracking — Kanéo MCP

Work is tracked in Kanéo, not in TODO comments. The `kaneo` MCP server
(remote `https://kaneo.t2ol.org/api/mcp`, OAuth) is configured in the agent harness; if the session
expires, re-authenticate with `mcp({ action: "auth-start", server: "kaneo" })`. Tools are named
`kaneo_<tool>` (e.g. `kaneo_list_tasks`, `kaneo_create_task`, `kaneo_update_task_status`). Kanéo tasks
are synced to GitHub issues: a comment posted on a task shows up on its issue through a bot, so write
it once in Kanéo and do not duplicate it by hand.

| Thing | Value |
|---|---|
| Project | `gotenberg rs` — `projectId` `g6xaqpjmeklcgb3d6s501c5h` |
| Workspace | `workspaceId` `GAiYlKA3Nr2yEh3Ea40IY0f0tvK4rjQ0` |
| Statuses (`status`) | `to-do`, `in-progress`, `in-review`, `done` |
| Priorities | `no-priority`, `low`, `medium`, `high`, `urgent` |

Parent tasks (subtasks hang off these):

| # | Parent task |
|---|---|
| 1 | Contrat HTTP Gotenberg : multipart, erreurs, sorties, downloadFrom |
| 2 | Socle : binaire unique + serveur HTTP |
| 3 | Packaging et documentation d'usage |
| 4 | Budgets par requête, file bornée, annulation réelle |
| 5 | LibreOffice optionnel (soffice) |
| 6 | Sécurité par défaut (SSRF, file://, archives) |
| 7 | Sentry : erreurs et logs uniquement |
| 8 | Qualité : parité, fuzz, CI |
| 9 | Moteur PDF lopdf : les 24 stages + machine à états |
| 10 | Renderer HTML/URL : Obscura uniquement, sans Chromium |

Workflow:

1. Read the board before starting: `kaneo_list_tasks({ projectId, status: "to-do" })`, then
   `kaneo_get_task_relations` on the candidate to see its subtasks.
2. Claim the subtask you are actually doing: `kaneo_update_task_status({ taskId, status: "in-progress" })`.
   Do not move a parent to `in-progress` while its subtasks are untouched.
3. Subtasks are created with `kaneo_create_task_relation({ sourceTaskId: <parent>,
   targetTaskId: <child>, relationType: "subtask" })` — `sourceTaskId` is the **parent**.
4. Every completed task must be committed and pushed to the `main` branch on GitHub
   (`git push origin main`); a task is not done until that push succeeds. Then set the subtask to
   `done` and leave a comment with `kaneo_create_task_comment({ taskId, content })`: what changed,
   which files, which test proves it.
5. A new gap discovered mid-work ⇒ create the task first (parent + subtask), then fix it.
   Descriptions cite the `docs/` section they come from.
6. Do not invent statuses, priorities or labels outside the lists above.

## Scope discipline

The smallest change that fully solves the task. No speculative abstraction, no config option nobody
asked for, no "for later" scaffolding. If a shortcut has a known limit, mark it
`shortcut: <limit>, <when to upgrade>` and open a Kanéo task for it.
