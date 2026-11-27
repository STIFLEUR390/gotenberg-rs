# AGENTS.md

Instructions for coding agents working in this repository. Loaded from the workspace root;
nested `AGENTS.md` files (e.g. `src/pdf/AGENTS.md`) override these rules for their subtree.

## What this project is

`gotenberg-rs` is a document-to-PDF engine in Rust that exposes a **Gotenberg 9 compatible
HTTP API**. The point is drop-in replacement: existing clients, form field names, headers and
error bodies must keep working.

Status: **specification only**. There is no `Cargo.toml` yet. The reference for what the API
must do is `docs/02-api-reference.md` + `docs/reference/openapi-gotenberg-9.yaml`; the study of
Gotenberg itself is `docs/01`, `docs/03`, `docs/04`; our design is `docs/05` and `docs/06`.

## Honesty rule (hard)

Never document a feature as working before it is implemented and tested. When a capability is
out of scope, it returns `501` with a typed problem+json body — it does not silently degrade.
README, `docs/` and `--help` must describe the code as it is today.

## Layout

```
docs/            study, API contract, limits, design, Rust stack, parity roadmap
docs/reference/  vendored Gotenberg 9 OpenAPI spec (source of truth for the surface)
src/             binary crate (planned: api/, pdf/, render/, libreoffice/, config/, telemetry/)
tests/           parity + golden corpus tests
deploy/          compose.yaml, Dockerfile, sentry.md
```

## Commands

```bash
cargo fmt --all                                   # before every commit
cargo clippy --all-targets -- -D warnings         # must stay clean
cargo test                                        # unit + parity + golden
cargo build --release --target x86_64-unknown-linux-musl
cargo deny check                                  # licenses and advisories
```

## Rust conventions

- Rust 2024 edition. `axum` + `tokio` for HTTP, `lopdf` for PDF, `chromiumoxide` as the CDP client
  driving **Obscura** (Chromium is never launched, bundled or downloaded), `clap` for flags, `tracing`
  for logs, `sentry` + `sentry-tracing` for error capture.
- No `unwrap`/`expect`/`panic!` on the request path: every failure becomes a typed error mapped
  to a status code. Panics inside handlers are caught and returned as `500`.
- CPU-bound PDF work (lopdf) runs in `spawn_blocking`, never on the async reactor.
- Files, not memory: multipart uploads stream to `tempfile` on disk; intermediates are deleted as
  soon as the next stage consumes them.
- New dependency ⇒ one line in `docs/06-rust-stack.md` explaining why the existing crates cannot
  do the job. No dependency for something the standard library does.
- Errors: `thiserror` enums in `src/error.rs`, converted to `application/problem+json`
  (`type`, `title`, `status`, `detail`). The `detail` string stays Gotenberg-compatible so clients
  that parse it do not break.

## Compatibility invariants

- Any change to a route, field, header or status code requires, in the same commit: the OpenAPI
  spec under `docs/reference/`, `docs/02-api-reference.md`, and a parity test.
- Unknown form fields ⇒ `400`. `Gotenberg-Output-Filename`, `Gotenberg-Trace`,
  `Gotenberg-Version`, `Gotenberg-Queue-Time`, `Gotenberg-File-Order` are part of the contract.
- Page numbering: splitting produces `<name>_0.pdf` (zero-based), rendering produces
  `<name>_1.png` (one-based). Do not "fix" this.
- Upload order is the default; `Gotenberg-File-Order: alnum` sorts by filename for older clients.
- Renderer: **Obscura only**. `/forms/chromium/*` keeps its name because it is the contract; no Chromium
  binary, flag, dependency or fallback is ever added. A CSS construct Obscura cannot render is either
  rewritten by the compatibility pass or listed as an accepted difference in `docs/06-rust-stack.md`.
  It never triggers a silent fallback, and no response claims Chromium fidelity.

## Security invariants (never relax silently)

- `--deny-private-ips` is on by default; outbound requests are pinned to a resolved IP
  (anti-DNS-rebinding). `file://` and non-`http(s)` schemes are refused for navigations.
- One file per name: a duplicate filename is rejected or suffixed, never overwritten.
- Budgets are checked before work starts: body size, size per file, ZIP expansion ratio, page
  count, image pixels, LibreOffice wall time. Missing budget ⇒ typed `422`/`413`, never an OOM.
- A client disconnect cancels the work: kill the renderer subprocess, close the CDP context,
  delete the temp directory. No orphaned Obscura or `soffice`.

## Testing

- Parity tests are generated from the vendored OpenAPI spec: every field, every status code.
- Golden corpus in `tests/corpus/`: same inputs, assert status, headers and page count.
- Fuzz targets: PDF parser entry points and the `pages` grammar (`cargo fuzz`).
- A behaviour change without a test is an incomplete change.

## Git

- Conventional commits, English, imperative: `feat(pdf): implement split stage`,
  `fix(api): return 409 on unknown file id`, `docs: record Obscura launch flags`.
- One logical change per commit; `cargo fmt` + `clippy` + `test` green before committing.
- Never commit `target/`, temp files, PDFs produced by tests, or secrets. Never commit DSNs.

## Task tracking — Kanéo MCP

Work is tracked in Kanéo, not in TODO comments. The `kaneo` MCP server is configured in the agent
harness (OAuth, one-time `mcp({ action: "auth-start", server: "kaneo" })` if the session expires).

| Thing | Value |
|---|---|
| Project | `gotenberg rs` — `g6xaqpjmeklcgb3d6s501c5h` |
| Workspace | `GAiYlKA3Nr2yEh3Ea40IY0f0tvK4rjQ0` |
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
4. When the work is merged, set the subtask to `done` and leave a comment with
   `kaneo_create_task_comment({ taskId, content })`: what changed, which files, which test proves it.
5. A new gap discovered mid-work ⇒ create the task first (parent + subtask), then fix it.
   Descriptions cite the `docs/` section they come from.
6. Do not invent statuses, priorities or labels outside the lists above.

## Scope discipline

The smallest change that fully solves the task. No speculative abstraction, no config option
nobody asked for, no "for later" scaffolding. If a shortcut has a known limit, mark it
`shortcut: <limit>, <when to upgrade>` and open a Kanéo task for it.
