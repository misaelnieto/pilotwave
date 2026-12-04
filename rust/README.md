# Pilotwave Rust workspace

## Layout

```
rust/
  Cargo.toml                 # virtual workspace, resolver = "3"
  crates/
    pilotwave/               # library: core execution infra + common CLI
    pilotwave-email/         # binary: pilotwave.email
    pilotwave-image/         # binary: pilotwave.image
    pilotwave-html/          # binary: pilotwave.html
```

| Crate | Kind | Responsibility |
| --- | --- | --- |
| `pilotwave` | library | Common execution infrastructure and CLI behavior |
| `pilotwave-email` | binary | Claim and execute email tasks |
| `pilotwave-image` | binary | Process existing image files |
| `pilotwave-html` | binary | Render HTML to PNG with Obscura |

Each worker is compiled as an independent binary and never loads another
worker's domain dependencies or handlers.

## Build

```bash
cd rust
cargo check --workspace
cargo fmt --all -- --check
```

The skeleton declares no external crates, so it builds offline.

## Intentionally not implemented

- queue claim / finalize / retry SQL and the claim loop;
- heartbeat writes and daemon management;
- CLI parsing, exit-code policy, and output rendering;
- email payload validation and SMTP delivery;
- image path policy, decoding/encoding, and atomic publication;
- Obscura process lifecycle and HTML rendering.

`todo!()` bodies and `TODO(implementation)` markers point at the ADR-005
section that owns each piece. `main` in every worker prints a
`skeleton: not implemented` line and exits non-zero on purpose.

## Dependency policy

- `pilotwave` stays dependency-light: no `lettre`, `image`, `mrml`, or
  Obscura client.
- Worker crates depend on `pilotwave`, never the reverse.
- Domain dependencies live only in the crate that needs them.
- Obscura is an external binary, never a linked dependency.

## Next implementation steps

1. Core: `.env` loading and common config (`config.rs`).
2. Core: claim/finalize/retry boundaries and backoff (`queue.rs`).
3. Core: runner loop, heartbeat, and daemon behavior (`runner.rs`,
   `heartbeat.rs`).
4. Core: shared path policy and atomic writes (`fs.rs`).
5. Core: shared CLI surface plus each worker's `doctor` (`cli.rs`).
6. Domains: payload parsing/validation, then execution logic.
