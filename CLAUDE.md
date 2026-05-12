# CLAUDE.md

Guidance for Claude Code when working in this repository.

## Current State

Greenfield repository. No `Cargo.toml` or `src/` exists yet — everything described below is the intended target architecture. When making the first changes, treat module paths in this document as a layout to **create**, not a layout to read.

Next planned step (`todo.txt`): a minimal `serve` binary that reads `application.toml`, starts the axum server on the configured port, and renders an index page listing `[databases.*]` entries with per-pool reachability (online/offline).

## Supported Databases

The supported set is closed and exhaustive: **PostgreSQL, Microsoft SQL Server, SQLite.** Nothing else. Do not add MySQL/MariaDB, Oracle, DuckDB, or any other backend — config files using an unrecognised `driver` value must fail at load time, not silently fall back.

PostgreSQL and SQLite are served by `sqlx`; MSSQL goes through `tiberius` (`sqlx` has no MSSQL backend). All three are surfaced through the same `Driver` enum and `PoolRegistry` so callers don't branch on backend.

## Authoritative Rust Rulebook

`spec.txt` is the canonical source for Rust coding rules in this repository (toolchain, lint config, error handling, docs, API design, security, unsafe, testing, formatting). Read it before writing non-trivial Rust. The sections below capture only the highlights that drive day-to-day decisions; on any conflict, `spec.txt` wins.

## Project Overview

A standalone **report generator** written in Rust. It:

- Connects to one or more SQL databases (config-driven).
- Executes parameterized SQL queries defined in `reports.conf`.
- Renders results into HTML and/or PDF using user-editable templates with `{{ variables }}` placeholders.
- Optionally sends the rendered output via SMTP as an email attachment.
- Exposes an embedded HTTP server for live logs, pool/connection status, and on-demand report runs.

The tool is intended to run as a long-lived service (systemd unit) or as a one-shot CLI invocation. Both modes share the same library code.

## Recommended Crate Stack

Pin to current stable majors; bump in a single PR with explicit justification.

| Concern | Crate | Notes |
|---|---|---|
| Async runtime | `tokio` (`full` features) | Required by sqlx, axum, lettre. |
| Web framework | `axum` | Pairs cleanly with tower middleware and tokio. |
| Static assets / forms | `tower-http` | `ServeDir`, `TraceLayer`, compression. |
| SQL (Postgres, SQLite) | `sqlx` | Use `runtime-tokio-rustls`. Enable only the features for the supported drivers: `postgres`, `sqlite`. |
| SQL (MS SQL Server) | `tiberius` | `sqlx` does not ship an MSSQL backend; MSSQL goes through `tiberius` directly. Wire it behind the same `Driver` enum so callers don't branch. |
| Config | `config` + `serde` + `toml` | Layered: defaults → file → env (`APP__SECTION__KEY`). |
| Logging | `tracing` + `tracing-subscriber` | JSON layer for files, fmt layer for stdout, custom broadcast layer for the web UI. |
| HTML templating | `tera` | Jinja-like; loads templates at startup, supports reload in dev. |
| PDF (HTML → PDF) | `chromiumoxide` | Highest fidelity, requires a headless Chromium binary on the host. |
| PDF (pure Rust fallback) | `genpdf` or `printpdf` | Use only if Chromium dependency is unacceptable (e.g. air-gapped). |
| Email | `lettre` (with `tokio1`, `rustls-tls`, `builder`) | Supports STARTTLS, implicit TLS, auth, attachments. |
| CLI | `clap` (derive) | Subcommands: `serve`, `run <report>`, `list-reports`, `check-config`. |
| Errors | `thiserror` for library errors, `anyhow` only at binary boundary. |
| Time | `time` or `chrono` — pick one and stay consistent. `time` is preferred for new code. |
| Serde helpers | `serde_with` | Useful for human-friendly TOML (durations, byte sizes). |

Avoid: `diesel` (conflicts with sqlx), `actix-web` (we already chose axum), `lazy_static` (use `OnceLock` or `once_cell`).

## Module Layout

```
src/
  main.rs              # CLI entrypoint, dispatches to subcommands
  lib.rs               # re-exports public API for tests
  config/
    mod.rs             # AppConfig type, loader, validation
    application.rs     # database connection definitions
    reports.rs         # report definitions (parsed from reports.conf)
    smtp.rs            # SMTP settings
  db/
    mod.rs             # Pool registry: HashMap<String, AnyPool>
    health.rs          # Periodic pool ping, exposed metrics
  reports/
    mod.rs             # Report execution pipeline
    params.rs          # Parameter binding & validation
    render.rs          # Tera context construction
  templates/
    mod.rs             # Tera loader, filters, helpers
  pdf/
    mod.rs             # HTML → PDF via chromiumoxide (feature-gated)
  email/
    mod.rs             # lettre transport, MIME assembly
  web/
    mod.rs             # axum router
    routes/
      status.rs        # GET /status — pool health, last runs
      logs.rs          # GET /logs (SSE stream)
      reports.rs       # GET /reports, POST /reports/{id}/run
    sse.rs             # broadcast layer ↔ SSE bridge
  logging/
    mod.rs             # tracing setup + broadcast layer for the web UI
templates/             # user-editable .html templates (Tera syntax)
config/
  application.toml
  reports.toml
  smtp.toml
```

Keep `main.rs` thin: parse args, load config, build the service, hand off. All real logic lives in `lib.rs` so it is testable.

## Configuration Files

All three are TOML. Use `.conf` extension only if the user insists; internally they are TOML. Loader merges them and applies env overrides.

### `application.toml`

```toml
[server]
bind = "127.0.0.1:8080"
base_url = "http://localhost:8080"

[logging]
level = "info"           # trace|debug|info|warn|error
file = "/var/log/reportgen/app.log"
json = false
buffer_lines = 500       # ring buffer size for the web log view

[databases.warehouse]
driver = "postgres"
url = "postgres://reader@db.intern/warehouse"
max_connections = 8
acquire_timeout_secs = 5

[databases.legacy]
driver = "mssql"
url = "mssql://user:pw@legacy:1433/erp"
max_connections = 4
```

### `reports.toml`

```toml
[[report]]
id = "monthly_sales"
title = "Monthly Sales — {{ month }}/{{ year }}"
database = "warehouse"
template = "monthly_sales.html"
output = ["html", "pdf"]            # any subset
parameters = [
  { name = "year",  type = "int", required = true },
  { name = "month", type = "int", required = true, min = 1, max = 12 },
]
query = """
SELECT region, SUM(amount) AS total
FROM sales
WHERE EXTRACT(YEAR FROM created_at) = $1
  AND EXTRACT(MONTH FROM created_at) = $2
GROUP BY region
ORDER BY total DESC
"""

[report.email]                       # optional: auto-send on run
to = ["controlling@example.com"]
subject = "Monthly Sales {{ month }}/{{ year }}"
body = "See attached report."
```

Parameter placeholders in `query` use the driver's native syntax (`$1` for Postgres, `?` for SQLite, `@P1` for MSSQL). Title/subject/body run through Tera and see the same context the template does.

### `smtp.toml`

```toml
[smtp]
host = "mail.intern"
port = 587
encryption = "starttls"   # starttls|tls|none
username = "reports"
password_env = "SMTP_PASSWORD"   # read from env, never store the secret in TOML
from = "Report Generator <reports@example.com>"
timeout_secs = 30
```

Resolve `*_env` indirections at load time. Never log resolved secrets — redact in `Debug` impls.

## Template Conventions

- Tera templates live in `templates/`, are loaded at startup, watched in `--dev` mode.
- Provide a shared `templates/_base.html` with minimal inline CSS (no external assets — PDF rendering breaks on missing fonts/CDN calls).
- Available context per report:
  - `report.id`, `report.title`
  - `params.*` — validated parameters
  - `rows` — `Vec<HashMap<String, JsonValue>>` from the query
  - `columns` — ordered column names
  - `generated_at` — RFC 3339 timestamp
  - `meta.database`, `meta.row_count`, `meta.duration_ms`
- Register custom Tera filters as needed: `fmt_number`, `fmt_date`, `de_decimal`. Add them in `templates/mod.rs`, never inline.

Minimal example:

```html
{% extends "_base.html" %}
{% block content %}
<h1>{{ report.title }}</h1>
<p>Generiert am {{ generated_at | fmt_date }}.</p>
<table>
  <thead><tr>{% for c in columns %}<th>{{ c }}</th>{% endfor %}</tr></thead>
  <tbody>
  {% for row in rows %}
    <tr>{% for c in columns %}<td>{{ row[c] }}</td>{% endfor %}</tr>
  {% endfor %}
  </tbody>
</table>
{% endblock %}
```

## PDF Pipeline

1. Render HTML via Tera into a `String`.
2. Hand it to a long-lived `chromiumoxide` browser instance (one per process, lazy-init).
3. `page.set_content(html).await?` → `page.pdf(PdfParams::default()).await?` → `Vec<u8>`.
4. Cache nothing — every run is a fresh page.

Gate the Chromium dependency behind a `pdf-chromium` feature so air-gapped builds can use the `genpdf` backend instead. Both backends implement the same `PdfBackend` trait.

## Web Server

Routes:

- `GET /` — minimal HTML index listing reports + status.
- `GET /status` — JSON: per-pool `{ id, driver, in_use, idle, last_ping_ok, last_ping_at }`. `id` is the `[databases.<id>]` key from `application.toml` and is what report queries reference.
- `GET /logs` — SSE stream of the in-memory ring buffer plus live events.
- `GET /reports` — list configured reports.
- `POST /reports/{id}/run` — body holds parameters; returns rendered file or job id.

Logs reach the web UI through a custom `tracing_subscriber::Layer` that pushes formatted events into a `tokio::sync::broadcast::Sender<LogLine>`. The SSE handler subscribes per-connection. Keep payloads small — strip ANSI, cap line length.

Bind defaults to loopback. If the user binds to a non-loopback address, **require** an auth token via `Authorization: Bearer …` middleware. Fail loudly at startup if a public bind has no token.

## Build & Run

```bash
cargo run -- serve                              # long-running web service
cargo run -- run monthly_sales --year 2026 --month 4
cargo run -- check-config                       # validates all three TOML files, dry-runs queries with EXPLAIN
cargo build --release --features pdf-chromium
```

`sqlx` offline mode: set `SQLX_OFFLINE=true` for CI builds; commit `.sqlx/` only if compile-time query checking is used. For this project, queries come from config, so prefer **runtime** sqlx APIs (`sqlx::query_with`) over `query!`/`query_as!` macros.

## Code Style

Non-negotiables (full ruleset in `spec.txt`):

- `cargo fmt --check` and `cargo clippy -- -D warnings` must pass; CI enforces both. `rustfmt.toml` pins `max_width = 100` and `imports_granularity = "Crate"`.
- Crate root carries `#![forbid(unsafe_code)]` plus the full `deny`/`warn` block from `spec.txt §2` (pedantic, nursery, cargo, missing_docs, etc.). To introduce `unsafe`, follow the five-step exception path in `spec.txt §10` — don't just downgrade the attribute.
- No `.unwrap()` / `.expect()` / `panic!` / `todo!` / `unimplemented!` in library code. `.expect()` is permitted only in `main()` (naming the invariant), tests, and `build.rs`.
- One `thiserror` enum per module; errors flow upward via `#[from]`. `anyhow::Result` is allowed only in `main.rs` and integration tests.
- Public APIs return `Result<T, E>` — never `Option` when the reason for absence matters. Every public item gets a doc comment with `# Errors` and (for non-trivial items) `# Example`.
- Prefer the newtype pattern for invariants; no `bool` flags in public function signatures (use a named enum). See `spec.txt §5`.
- Secrets use `secrecy::Secret<T>`; never `String`. Redact in `Debug`. Validate env vars into typed values at startup — don't carry raw `OsString` through the app.
- Logging: `tracing::instrument` on every async fn that crosses a module boundary; use `skip(self, pool)` aggressively to keep spans clean. Never log secrets or full query results — log `meta.row_count`, `meta.duration_ms`.
- Async: prefer `tokio::spawn` only for genuinely independent work; otherwise just `.await`. No blocking I/O inside async functions — wrap with `spawn_blocking` if unavoidable (PDF backend may need this).
- Time: store as `OffsetDateTime` (UTC) internally, format only at the rendering boundary.

## Testing

- Unit tests next to the code (`#[cfg(test)] mod tests`); integration tests in `tests/`, one file per feature area.
- Every public function gets at least one test; every `Err` variant of a public `Result`-returning function gets a test that triggers it (`spec.txt §11.1`).
- Don't use `.unwrap()` / `.expect()` in tests that can produce false negatives — return `Result<(), Box<dyn Error>>` and use `?`, or assert with `matches!` on the specific error variant.
- Database tests use `sqlx::test` against a disposable Postgres container (`testcontainers` crate) — never against the configured production pools.
- Template tests assert that golden HTML files match (`insta` snapshots).
- PDF tests assert byte length is non-zero and the first four bytes are `%PDF`; visual diffing is out of scope.

## Common Tasks

- **Add a report**: append a `[[report]]` block, drop a Tera template in `templates/`, run `check-config`.
- **Add a database driver**: enable the sqlx feature, add a `Driver::*` variant, extend the pool registry's `connect` match.
- **Add a Tera filter**: register in `templates/mod.rs::build_engine`, add a unit test with a fixed input.
- **Rotate SMTP credentials**: change the env var pointed to by `password_env`; restart. No code change.

## Workflow Before Reporting Work Complete

Run the full check suite and fix everything it surfaces:

```bash
cargo fmt --check && cargo clippy -- -D warnings && cargo test
```

A new compiler or clippy warning is a failure, even if it pre-existed elsewhere — don't widen the warning surface. Prefer minimal diffs; change only what the task requires. When touching security-sensitive code (auth, secrets, path handling, deserialization of external input), leave a `// SECURITY:` comment naming the threat model consideration at that point.

## Gotchas

- `sqlx::AnyPool` is convenient but loses type info — for performance-critical paths, branch on driver and use the typed pool.
- `chromiumoxide` leaks Chromium processes if the browser handle is dropped without `close().await`. Wrap in a struct with an explicit `shutdown()` and call it on SIGTERM.
- Tera's autoescape is **off** for `.html` extensions only when you ask for it — verify `Tera::autoescape_on(vec!["html"])` is set.
- `lettre` with `rustls-tls` ignores the system trust store on some distros; if certs fail, switch to `native-tls` or pass an explicit `ClientConfig`.
- Reading TOML with arbitrary table names (database names, report ids) requires `#[serde(flatten)]` on a `HashMap` field — easy to get wrong; mirror the patterns in `config/application.rs`.

## License & Secrets Hygiene

- Never commit `*.toml` files containing real credentials. Ship `*.example.toml` only.
- `.gitignore` must cover: `target/`, `*.log`, `config/*.toml` (except `*.example.toml`), `.sqlx/` if used.
