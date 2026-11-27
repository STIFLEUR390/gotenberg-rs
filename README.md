# gotenberg-rs

A document-to-PDF engine written in Rust, with an HTTP API compatible with
[Gotenberg 9](https://gotenberg.dev): same routes, same form fields, same headers, same status codes.

One static binary. No Docker required. No Go toolchain. No `chromedp` pin. PDF work in pure Rust
(`lopdf`), HTML/URL rendering over CDP with [Obscura](https://github.com/h4ckf0r0day/obscura) by default,
Chromium when you need it, LibreOffice only if you ask for it.

> **Status: specification.** The design is complete and lives in [`docs/`](docs/); the implementation is
> next. Nothing in this repository claims to work yet except the documents that describe it. Watch the
> repository or open an issue if you want to follow along.

## Why

Gotenberg is a good product with a heavy deployment story: three engines, three failure modes, an image
around 1 GB, a Go module that pins `chromedp` (and breaks its build when Chrome ships), native PDF/A and
signature flags whose result is not verified, and a per-memory-limit watchdog that kills every in-flight
conversion when one request eats too much RAM.

`gotenberg-rs` keeps the contract that makes Gotenberg useful — `POST /forms/pdf/pipe`,
`POST /forms/chromium/convert/html`, `Gotenberg-Trace`, `Gotenberg-Output-Filename`, archives, `401`,
`409` for unknown downloads, `429` when the queue is full, `422` for locked PDFs — and replaces the
implementation: one typed execution path, one process, per-request budgets, real cancellation, and a
renderer that fits in 70 MB.

## What changes

| | Gotenberg 9 | gotenberg-rs |
|---|---|---|
| PDF engine | `litho` (Go) | `lopdf` (Rust), fuzzed |
| HTML engine | Chromium only, ~300 MB | **Obscura** by default (~70 MB, ~30 MB RAM), Chrome opt-in |
| Office engine | LibreOffice + LibreOfficeKit, always on | `soffice` subprocess, optional, 404 when absent |
| Binary | Go + external engines | one static musl binary (`cargo install`, no Docker) |
| Memory limit | global, kills the shared engine | per-request budget |
| Queue | global, unbounded by default | bounded, `429` + `Retry-After` + `Gotenberg-Queue-Time` |
| Errors | `text/plain` | `application/problem+json` + the original Gotenberg text in `detail` |
| Page ranges | space-separated string | JSON array, same grammar, both accepted |
| File order | alphabetical | upload order, `Gotenberg-File-Order: alnum` for compatibility |
| Telemetry | OpenTelemetry push, no `/metrics` | Sentry only (errors + logs, 7-day retention), no metrics stack |
| Stages | per-route handlers + `native*` duplicates | one `Stage` enum, one executor, verbs and `native*` both translated |

The full list of 16 improvements and their status is in
[`docs/05-improvements.md`](docs/05-improvements.md); the 15 concrete defects it fixes are in
[`docs/04-limits.md`](docs/04-limits.md).

## Documents

| File | Content |
|---|---|
| [`docs/01-gotenberg-overview.md`](docs/01-gotenberg-overview.md) | What Gotenberg is, its three engines, its variants, its ecosystem |
| [`docs/02-api-reference.md`](docs/02-api-reference.md) | Complete route/field/header/status reference, the 24 PDF stages, ordering rules |
| [`docs/03-go-architecture.md`](docs/03-go-architecture.md) | How the Go implementation is built, and its translation to Rust |
| [`docs/04-limits.md`](docs/04-limits.md) | The 15 defects found in the current implementation |
| [`docs/05-improvements.md`](docs/05-improvements.md) | The 16 targeted improvements, each mapped to a limitation |
| [`docs/06-rust-stack.md`](docs/06-rust-stack.md) | Crates chosen, versions, and why the alternatives were rejected |
| [`docs/reference/openapi-gotenberg-9.yaml`](docs/reference/openapi-gotenberg-9.yaml) | The upstream OpenAPI 3.1 spec, vendored (48 operations) |

## Planned API surface

Everything Gotenberg 9 exposes, minus what would be a lie:

```
GET  /health   GET /version   GET /debug
POST /forms/pdf/merge        /split      /convert      /rotate      /flatten
     /forms/pdf/remove        /stamp      /watermark    /metadata    /read-metadata
     /forms/pdf/optimize      /encrypt    /decrypt      /uncompress  /compress
     /forms/pdf/embed         /bookmarks  /extract-text /extract-images
     /forms/pdf/pipe
POST /forms/chromium/convert/{url,html,markdown}      /screenshot/{url,html,markdown}
POST /forms/libreoffice/convert
```

`pdfa`, `remediate` (beyond header maintenance) and `sign` answer `501` with a typed reason instead of
pretending: PDF/A conformance needs a validator (veraPDF), PAdES signing needs an RFC 3161 timestamp
authority. Documented in [`docs/05-improvements.md`](docs/05-improvements.md) §14.

## Compatibility contract

Drop-in for code that already talks to Gotenberg:

- routes and multipart field names;
- `Gotenberg-Trace`, `Gotenberg-Output-Filename`, `Gotenberg-Webhook-*` headers;
- archive when several outputs, `Content-Disposition` with both `filename` and `filename*`;
- `401` / `409` / `422` / `429` semantics, including the "unknown `downloadFrom` ID" case;
- zero-based `split` names (`<name>_0.pdf`), one-based `render` names (`<name>_1.png`) — Gotenberg's own
  inconsistency, kept on purpose, documented in [`docs/02-api-reference.md`](docs/02-api-reference.md).

Two deliberate breaks: unknown form fields are rejected (`400`, no silent typo), and `nativePageRanges`
without a `stages` array keeps working while the stage form is preferred.

## Design decisions in one screen

1. **One execution path.** `native*` flags are translated into stages, then executed by a single
   `Stage`-driven executor over files. No second implementation, no drift.
2. **Files, not buffers.** A stage writes a file; the next stage reads it; the previous file is deleted.
   Output is served from an open file descriptor with `Content-Length`, and unlinked before the response
   starts, so cancellation cannot leak disk or memory.
3. **Budgets, not watchdogs.** Body size, per-file size, archive expansion ratio, page count, image pixels,
   LibreOffice runtime: all enforced per request, before the work, with a `422`/`413` that names the limit.
4. **Cancellation is real.** A disconnect cancels the token, kills the child process, closes the CDP
   connection and removes the temporary directory.
5. **Secure by default.** `--deny-private-ips` on, body and archive limits on, no macros, no `file://`.
   The permissive mode is one flag away, and the startup log says which mode is active.
6. **Honest features.** No flag that returns a success code for work it did not do.

## Building (once the implementation lands)

```bash
cargo install --path .
gotenberg-rs serve --port 3000 --renderer obscura
```

`--renderer chrome` falls back to Chromium/Chrome from `PATH`; `--renderer none` disables the HTML routes
(404, like a Gotenberg image variant without Chromium).

## License

MIT — see [LICENSE](LICENSE). Gotenberg is MIT too; this project shares no code with it, only the HTTP
contract.
