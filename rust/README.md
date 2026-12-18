# Pilotwave Rust workspace

## Layout

```
rust/
  Cargo.toml                 # virtual workspace, resolver = "3"
  crates/
    pilotwave/               # library: core execution infra + common CLI
    pilotwave-bins/          # aggregator crate shipping all wave binaries
    pilotwave-email/         # binary: pilotwave.email
    pilotwave-image/         # binary: pilotwave.image
    pilotwave-html/          # binary: pilotwave.html
```

| Crate | Kind | Responsibility |
| --- | --- | --- |
| `pilotwave` | library | Common execution infrastructure, CLI, DB access, heartbeat, config |
| `pilotwave-bins` | aggregator | Stages all three wave binaries for the maturin wheel |
| `pilotwave-email` | binary | Claim and execute email tasks |
| `pilotwave-image` | binary | Process existing image files |
| `pilotwave-html` | binary | Render HTML to PNG with Obscura |

Each worker is compiled as an independent binary and never loads another
worker's domain dependencies or handlers.

## Build

```bash
cd rust
cargo check --workspace
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

The workspace depends on external crates (tokio, sqlx, clap, image, lettre,
etc.) and builds against the task contracts in `contracts/tasks/` (see
`pilotwave`'s `build.rs`, which generates Rust payload types from those JSON
schemas).

## Worker model

- `pilotwave` is dependency-light for domain concerns: no `lettre`, `image`,
  or Obscura client. Domain dependencies live only in the crate that needs
  them.
- `pilotwave-email` adds `lettre` for SMTP delivery.
- `pilotwave-image` adds `image` for decoding/encoding.
- `pilotwave-html` shells out to the external Obscura binary; Obscura is never
  a linked dependency.
- Worker crates depend on `pilotwave`, never the reverse.

## Payload types

Rust task payloads are generated at build time from `contracts/tasks/*.json`
by `rust/crates/pilotwave/build.rs`. A change to those JSON files regenerates
the `Task` enum and its kwargs structs; keep them in sync with the Python
task definitions and `contracts/CONTRACT.md`.

## Packaging

`just build` runs `maturin` against `rust/crates/pilotwave-bins/Cargo.toml`
for the host platform, producing a wheel in `dist/` that contains all three
binaries. Release recipes pin each target: `build-release-musl`
(`x86_64-unknown-linux-musl`), `build-release-gnu`
(`x86_64-unknown-linux-gnu`) and `build-release-windows`
(`x86_64-pc-windows-msvc`).

## Operational notes

- `pilotwave-html` requires an external Obscura binary (`PILOTWAVE_OBSCURA_BIN`)
  and configured output roots; see `docs/07-USER-GUIDE/02-CONFIGURATION.md`.
- Read-only commands (`status`, `list`, `inspect`, `is-alive`) must not require
  wave runtime config such as SMTP or Obscura.
- Heartbeat rows are keyed per queue: `pilotwave.email`, `pilotwave.image`,
  `pilotwave.html`.