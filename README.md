# gotenberg-rs

A document-to-PDF engine written in Rust, with an HTTP API compatible with
[Gotenberg 9](https://gotenberg.dev): same routes, same form fields, same headers, same status codes.

One static binary. No Docker required. No Go toolchain. No `chromedp` pin.

> **Status: partial PDF engine, HTTP socle, Office in-process and Obscura rendering.** The routes, the
> multipart contract, the error model, authentication, `downloadFrom`, the output rules and the server
> lifecycle work and are tested. `lopdf` handles a first set of PDF routes (pages, attachments,
> bookmarks, text extraction); [Obscura](https://github.com/h4ckf0r0day/obscura) 0.2.9 serves
> `/forms/chromium/{convert,screenshot}/{html,markdown,url}` over raw CDP, with no Chromium. Remaining
> PDF operations and documented options without an equivalent answer `501` with a typed problem
> document. [`docs/07-parity-and-roadmap.md`](docs/07-parity-and-roadmap.md) is the exact inventory,
> and the README below only describes what runs today.

## What works today

| | |
|---|---|
| System routes | `GET /`, `GET`/`HEAD /health`, `GET /version`, `GET /debug` (opt-in) |
| Form routes | the 43 `POST /forms/...` operations of the contract are registered, with their exact field lists |
| Multipart | streamed to disk, per-body and per-file limits, unknown field → `400`, missing field → `400` |
| Errors | RFC 9457 `application/problem+json` carrying the Gotenberg text in `detail`; `Accept: text/plain` returns that text alone |
| Outputs | one file served as is, several zipped once, `Content-Disposition` with `filename` + `filename*`, `Gotenberg-Output-Filename` honoured |
| `downloadFrom` | single URL or JSON list, per-entry headers, redirects checked hop by hop, private addresses refused by default |
| Headers | `Gotenberg-Trace` echoed or invented, `Gotenberg-Version`, `Gotenberg-Queue-Time`, `Gotenberg-File-Order-Applied` |
| Auth | HTTP Basic and a static bearer token; `/`, `/health`, `/version` stay public |
| Lifecycle | `--api-root-path`, environment overrides flags, SIGTERM/SIGINT drains in-flight requests bounded by `--api-shutdown-timeout`; a second signal exits at once |
| Telemetry | Sentry (Rustrak) when `SENTRY_DSN` is set: one event per reportable `5xx`, `WARN`/`ERROR` logs, panics — never `4xx`, `501`, bodies or headers |
| Office | `/forms/libreoffice/convert` uses `soffice` when it is found (`--libreoffice-bin` or `PATH`); otherwise the built-in `office2pdf` engine converts `.docx`/`.xlsx`/`.pptx` in-process. ODF and legacy formats without `soffice` answer `501`, naming LibreOffice |
| Renderer | `/forms/chromium/{convert,screenshot}/{html,markdown,url}` uses **Obscura only** (`--renderer obscura`, the default; `--renderer none` or a missing binary ⇒ `404`). One `BrowserContext` and one CDP connection per request, disposed on completion/cancel; PDF is raster (no text layer); Markdown templates are restricted to text/comments/`{{ toHTML "file" }}` and sanitized; CSS compatibility pass runs on uploaded HTML/Markdown. Options without an Obscura equivalent answer `501` naming the field. |
| PDF (partial) | `merge`, `split`, `select`, `delete`, `insert`, `rotate`, `flatten-form`, `attach`, `detach`, `set-bookmarks`, `extract-text`, `extract-attachments`, `metadata`, `set-metadata`, `optimize`, `encrypt`, `decrypt`, `stamp-text`, `stamp-image`, `stamp-pdf`, `pipe` (typed stages, order validation) with `lopdf`; page grammar (`all`, ranges, `odd`/`even`/`last`, `!`, JSON list) |
| Quality | OpenAPI parity tests, golden corpus (PDF/DOCX/HTML), fuzz targets (`fuzz/`), `cargo deny`, GitHub Actions CI (fmt, clippy, tests, musl x86_64/aarch64, fuzz build) |
| Queues | per-engine slots (`--renderer-max-queue-size`, `--libreoffice-max-queue-size`), `429` + `Retry-After: 1` when full, never a silent wait |
| Archives | `archives` ZIPs are expanded under limits: 10 000 entries, ×20 expansion ratio, total ≤ body limit, one level, base names only |

Unimplemented routes and options (the remaining `/forms/pdf/*` operations, ODF without `soffice`,
documented options not written yet, and Obscura options without an equivalent such as
`preferCssPageSize`, `nativeTaggedPdf`, `header.html`/`footer.html`) answer:

```
HTTP/1.1 501 Not Implemented
Content-Type: application/problem+json

{"type":"https://gotenberg.rs/problems/unimplemented","title":"Not implemented","status":501,
 "detail":"/forms/pdf/render is part of the Gotenberg 9 contract, but its engine is not implemented ..."}
```

Nothing returns `200` for work it did not do.

## Run it

```bash
cargo build --release
./target/release/gotenberg-rs --api-port 3000   # `serve` is accepted as an alias
./target/release/gotenberg-rs --version         # version, commit and build date

curl -s localhost:3000/health
curl -s -X POST localhost:3000/forms/pdf/merge -F files=@a.pdf -F files=@b.pdf
```

To enable the HTML/URL renderer, pass `--renderer-bin /path/to/obscura` (or set `RENDERER_BIN`).

Static build (the documented deployment target):

```bash
rustup target add x86_64-unknown-linux-musl
sudo apt install musl-tools          # aws-lc-sys/ring compile C for musl
cargo build --release --target x86_64-unknown-linux-musl
```

**Size budget: 200 MB.** The release binary must stay under 200 MB, enforced by
`.github/workflows/release.yml`; the Docker image is that binary plus a CA bundle and `/tmp`, so the
two move together. The build measured **~93 MB** before the small renderer dependencies, mostly the
bundled Typst fonts that make in-process Office conversion work; CI enforces the 200 MB budget on the
real release binary. LibreOffice is **not** shipped in the image (a full install is around 500 MB): the
[vendored OpenAPI](docs/reference/openapi-gotenberg-9.yaml) route still accepts `--libreoffice-bin` for
ODF and legacy formats, which is also how a Gotenberg image variant without LibreOffice behaves. The
same applies to Obscura: the scratch image contains no renderer binary; mount a static one and set
`RENDERER_BIN` to enable `/forms/chromium/*`.

Container, on an empty `scratch` image (CA bundle and a writable `/tmp` only):

```bash
docker compose -f deploy/compose.yaml up --build
```

## Configuration

Every flag has an environment twin and **the environment wins over the flag**, as in Gotenberg.

| Flag | Env | Default | Meaning |
|---|---|---|---|
| `--api-port` | `API_PORT` | `3000` | listen port |
| `--api-bind-ip` | `API_BIND_IP` | `0.0.0.0` | listen address |
| `--api-root-path` | `API_ROOT_PATH` | `/` | prefix for every route |
| `--api-timeout` | `API_TIMEOUT` | `30s` | per-request budget → `503` |
| `--api-body-limit` | `API_BODY_LIMIT` | `50MB` | largest request body → `413` |
| `--api-max-file-size` | `API_MAX_FILE_SIZE` | `25MB` | largest single file → `413` |
| `--api-correlation-id-header` | `API_CORRELATION_ID_HEADER` | `Gotenberg-Trace` | correlation header name |
| `--api-shutdown-timeout` | `API_SHUTDOWN_TIMEOUT` | `10s` | drain budget after SIGTERM; second signal exits immediately |
| `--api-enable-debug-route` | `API_ENABLE_DEBUG_ROUTE` | `false` | serve `GET /debug` |
| `--api-enable-basic-auth` | `API_ENABLE_BASIC_AUTH` | `false` | require Basic credentials |
| `--api-basic-auth-username` | `API_BASIC_AUTH_USERNAME` | — | Basic username |
| `--api-basic-auth-password` | `API_BASIC_AUTH_PASSWORD` | — | Basic password |
| `--api-bearer-token` | `API_BEARER_TOKEN` | — | require `Authorization: Bearer <token>` |
| `--deny-private-ips` | `DENY_PRIVATE_IPS` | `true` | refuse private/loopback `downloadFrom` targets |
| `--download-from-max-redirects` | `DOWNLOAD_FROM_MAX_REDIRECTS` | `0` | redirects followed while downloading |
| `--libreoffice-bin` | `LIBREOFFICE_BIN` | `soffice` on `PATH` | LibreOffice binary; absent ⇒ `/forms/libreoffice/*` answers `404` |
| `--libreoffice-max-queue-size` | `LIBREOFFICE_MAX_QUEUE_SIZE` | `0` | concurrent LibreOffice conversions; `0` unbounded, full ⇒ `429` |
| `--renderer` | `RENDERER` | `obscura` | renderer engine: `obscura` or `none` (`none` ⇒ `/forms/chromium/*` answers `404`) |
| `--renderer-bin` | `RENDERER_BIN` | `obscura` on `PATH` | Obscura binary; absent ⇒ `/forms/chromium/*` answers `404` |
| `--renderer-max-queue-size` | `RENDERER_MAX_QUEUE_SIZE` | `0` | concurrent renderer conversions; `0` unbounded, full ⇒ `429` |
| `--allow-list` | `ALLOW_LIST` | — | `downloadFrom` hosts allowed: `example.com`, `*.example.com` |
| `--deny-list` | `DENY_LIST` | — | `downloadFrom` hosts always refused |
| `--sentry-dsn` | `SENTRY_DSN` | — | Sentry/Rustrak DSN; unset ⇒ no telemetry leaves |
| `--sentry-environment` | `SENTRY_ENVIRONMENT` | `production` | Sentry `environment` tag |
| `--sentry-release` | `SENTRY_RELEASE` | `gotenberg-rs@<version>` | Sentry `release` tag |

### Telemetry is opt-in

No DSN, no client: nothing leaves the process. With `SENTRY_DSN` set, a `5xx` becomes one event (status,
error detail, `Gotenberg-Trace` tag), `WARN`/`ERROR` logs and panics are captured. `4xx` and the `501` of
not-yet-built engines are deliberately **not** reported — otherwise every conversion would bury real
failures. Details and retention in [`deploy/sentry.md`](deploy/sentry.md).

## Why another Gotenberg

Gotenberg is a good product with a heavy deployment story: three engines, three failure modes, an image
around 1 GB, a Go module that pins `chromedp`, and a per-memory-limit watchdog that kills every in-flight
conversion when one request eats too much RAM.

`gotenberg-rs` keeps the contract that makes Gotenberg useful and replaces the implementation: one typed
execution path, one process, per-request budgets, real cancellation, and a renderer that fits in 70 MB.

| | Gotenberg 9 | gotenberg-rs |
|---|---|---|
| PDF engine | `litho` (Go) | `lopdf` (Rust), partial: pages, attachments, bookmarks, text, pipe, metadata, security, stamps, flow — *remaining operations not written yet* |
| HTML engine | Chromium only, ~300 MB | **Obscura 0.2.9 only** (~70 MB): no Chromium binary, flag or fallback, ever; PDF raster, gaps in [`docs/06-rust-stack.md`](docs/06-rust-stack.md) |
| Office engine | LibreOffice + LibreOfficeKit, always on | `office2pdf` embedded for `.docx`/`.xlsx`/`.pptx`; `soffice` optional for ODF/legacy; `501` naming LibreOffice without it |
| Binary | Go + external engines | one static musl binary |
| Errors | `text/plain` | `application/problem+json` + the Gotenberg text in `detail` |
| File order | alphabetical always | upload order, `Gotenberg-File-Order: alnum` for compatibility |
| Telemetry | OpenTelemetry push, no `/metrics` | Sentry only |

### No Chromium

The renderer is [Obscura](https://github.com/h4ckf0r0day/obscura) and nothing else. There is no
`--renderer chrome`, no `--chromium-*` flag, no bundled or downloaded Chromium, and no fallback. The route
prefix `/forms/chromium/*` stays because it is the contract.

Unsupported CSS is handled one of two ways, never silently: **rewritten** into Obscura's subset when an
equivalent exists (a compatibility pass runs on uploaded HTML/Markdown before printing and is tested HTML
in → HTML out; remote `url` pages are served as-is), or **accepted** and listed in
[`docs/06-rust-stack.md`](docs/06-rust-stack.md) with its visible effect measured against Obscura 0.2.9
(container size queries and variable fonts work; subgrid is partial; `mix-blend-mode` and
`backdrop-filter` are ignored). No response claims Chromium fidelity.

The 16 targeted improvements and their status are in [`docs/05-improvements.md`](docs/05-improvements.md);
the defects they answer are in [`docs/04-limits.md`](docs/04-limits.md).

## Documents

| File | Content |
|---|---|
| [`docs/02-api-reference.md`](docs/02-api-reference.md) | Route/field/header/status reference, the 24 PDF stages, ordering rules, our five deliberate deviations |
| [`docs/04-limits.md`](docs/04-limits.md) | The 15 defects found in the current implementation |
| [`docs/05-improvements.md`](docs/05-improvements.md) | The 16 targeted improvements, each mapped to a limitation |
| [`docs/06-rust-stack.md`](docs/06-rust-stack.md) | Crates chosen, versions, and why the alternatives were rejected |
| [`docs/07-parity-and-roadmap.md`](docs/07-parity-and-roadmap.md) | **What runs today**, what answers `501`, and in which order the rest lands |
| [`docs/reference/openapi-gotenberg-9.yaml`](docs/reference/openapi-gotenberg-9.yaml) | The upstream OpenAPI 3.1 spec, vendored |

## Development

```bash
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test                     # unit, HTTP contract, process-level shutdown
```

Tests build the router in memory (`tower::oneshot`) and spawn the real binary for the lifecycle checks.
Validation, fake-renderer (queue, restart, cancellation), PDF, Office, HTTP and process shutdown tests
need no engine. The real Obscura render tests (`tests/renderer.rs`, golden `sample.html` and
`sample-styled.html` in `tests/parity.rs`) run when `OBSCURA_BIN` points to a binary or `obscura` is on
`PATH`; otherwise they check the documented `404` when the renderer is absent. On memory-constrained
builders use `CARGO_PROFILE_DEV_DEBUG=0` to keep the linker under the cgroup limit.

## License

MIT — see [LICENSE](LICENSE). Gotenberg is MIT too; this project shares no code with it, only the HTTP
contract.
