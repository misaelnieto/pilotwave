---
title: Build target matrix (musl, gnu, Windows MSVC)
type: decision
status: accepted
date: 2026-12-18
---

# Decision 006: Build target matrix (musl, gnu, Windows MSVC)

## Context

Pilotwave ships three native Rust wave binaries inside one Python wheel. The
target matrix is x86_64 only: Linux musl, Linux gnu and Windows MSVC
(aarch64 is parked in issue #33). ADR-005 (R10) marks per-platform wheels,
tags and a discovery mechanism as must-fix before the first published
release. This ADR closes the decisions that block the CI build matrix
(issue #21): what "supported" means per target, the glibc floor for the gnu
wheel, how that wheel is built, the exact wheel tags, the binary layout per
platform, and which RAM comparisons are meaningful.

The wheel is produced by maturin with `bindings = "bin"`, which packages the
three `[[bin]]`s declared by the `pilotwave-bins` aggregator into the wheel's
`.data/scripts/`. Because the wheel contains no compiled Python extension,
maturin tags it `py3-none-<platform>` (verified against maturin 1.16.0
source: a `bin` bridge with no PyO3 bindings takes the "universal" tag
`py3`/`none`). One wheel therefore serves every Python >= 3.14 (gated only by
`requires-python`), so there is no per-CPython-version build matrix.

The issue body that spawned this ADR says "only musl is built today"; that is
no longer accurate. CI already builds and smoke-tests on `windows-latest` and
runs the full suite on `ubuntu-latest` and `windows-latest`; only the gnu
wheel has no CI job yet, and nothing in CI builds the gnu wheel today.

The labels TGT-1 and TGT-2 used in the sibling issues (#21, #24, #25) are not
defined in this repository. By their use, TGT-1 is the glibc floor (decided
here, section 2) and TGT-2 is the CI build matrix (issue #21, unblocked by
this ADR).

## Decision

### 1. What "supported" means per target

Support has two tiers. "Build + smoke" is the minimum a wheel target must
meet; "native tests" is the stronger bar the primary development targets
meet.

| Target | Wheel tag | Native tests | Build + smoke | Runtime |
| --- | --- | --- | --- | --- |
| `x86_64-unknown-linux-gnu` | `manylinux_2_34_x86_64` | `ubuntu-latest` (host) | `manylinux_2_34` container | full: 3 waves, all subcommands |
| `x86_64-unknown-linux-musl` | `musllinux_1_2_x86_64` | optional (issue #23) | `ubuntu-latest` + musl-tools | full: 3 waves, all subcommands |
| `x86_64-pc-windows-msvc` | `win_amd64` | `windows-latest` (host) | `windows-latest` (host) | `run --fg` + read-only CLI; `run --bg` deferred (#17) |

"Full runtime" means the worker's operational CLI works as documented on that
target. On Windows the runtime is deliberately reduced: `run --bg` is not
implemented yet (issue #17) and `pilotwave-html` needs an installed Obscura
binary (issue #16). Nothing on Windows is build-only: the core's
daemon/pidfile/signals/path-policy support is real and tested (see
`docs/05-DEVELOPERS/windows.md`).

### 2. glibc floor for the gnu wheel: manylinux_2_34

The gnu wheel targets `manylinux_2_34` (glibc >= 2.34). It is built in the
official `quay.io/pypa/manylinux_2_34_x86_64` image (AlmaLinux 9 base, glibc
2.34, GCC 14). A `manylinux_2_34` wheel installs via pip on any glibc >= 2.34
distribution: RHEL/Rocky/Alma 9+, Ubuntu 22.04+, Debian 12+, Fedora 35+, and
Amazon Linux 2023.

Rationale:

- The producer requires Python 3.14 and Django 6.x, which already presume a
  current-generation host. Aligning the glibc floor with the currently
  supported generation (RHEL 9-era, in support into ~2032) is consistent
  with that.
- The AlmaLinux 9 build base has the longest remaining maintenance horizon of
  the manylinux image lines, so the image itself needs migration latest.
- The wave binaries link only glibc: sqlx and lettre use rustls/ring, not
  OpenSSL or any third-party shared library. A higher floor therefore buys
  no extra library availability, only a narrower host set — which the Python
  floor has already narrowed anyway.
- The static musl binary remains the escape hatch for anything older: it is
  fully static and runs out-of-band (extracted, not via pip) on old glibc
  hosts as well as on Alpine.

Consequences, documented and accepted:

- RHEL 8 (glibc 2.28, maintenance through 2029), Ubuntu 20.04 (glibc 2.31)
  and Debian 11 (glibc 2.31) cannot install the wheel via pip; they fall back
  to building from the sdist (needs Rust) or to the static musl binary.
- The `manylinux_2_34` image is marked ALPHA by pypa and carries an x86-64-v2
  micro-architecture caveat (pypa/manylinux#1725): on x86_64, RHEL 9
  derivatives build system libraries for x86-64-v2. Pilotwave compiles its
  own Rust for the plain x86_64 baseline and grafts no dnf-built libraries,
  so exposure is limited; the CI smoke run is the gate, and the CPU baseline
  is documented in the support matrix (issue #31). The fallback to
  `manylinux_2_28` is a one-line change in the build recipe if the image
  proves unsuitable.

### 3. How the gnu wheel is built

Build inside the official manylinux container, never on `ubuntu-latest`. The
job runs `quay.io/pypa/manylinux_2_34_x86_64`, installs Rust (rustup) and
maturin inside it, then builds:

```bash
maturin build --release \
  --manifest-path rust/crates/pilotwave-bins/Cargo.toml \
  --target x86_64-unknown-linux-gnu \
  --compatibility manylinux_2_34 \
  --auditwheel check \
  --out dist
```

A manylinux tag is honest only if the binary was linked against that glibc.
`ubuntu-latest` (Ubuntu 24.04, glibc 2.39) linking against glibc 2.39 while
tagging `manylinux_2_34` would be a dishonest tag; auditwheel would either
fail or repair against a mismatched base. Only the matching container
guarantees the floor.

Verification:

- `--auditwheel check` fails the build if any symbol is versioned above
  `GLIBC_2.34` or any non-whitelisted shared library is linked.
- Additionally, `objdump -T` / `readelf --version-info` on each binary must
  show a maximum symbol version of `GLIBC_2.34`.
- Because the binaries link only glibc, `auditwheel repair` is a no-op;
  `check` is sufficient.

### 4. Exact wheel tags and pip resolution

| Target | `--compatibility` | Tag | Wheel filename |
| --- | --- | --- | --- |
| musl | `musllinux_1_2` | `musllinux_1_2_x86_64` | `pilotwave-<ver>-py3-none-musllinux_1_2_x86_64.whl` |
| gnu | `manylinux_2_34` | `manylinux_2_34_x86_64` | `pilotwave-<ver>-py3-none-manylinux_2_34_x86_64.whl` |
| msvc | (ignored) | `win_amd64` | `pilotwave-<ver>-py3-none-win_amd64.whl` |

Resolution per host:

- **glibc >= 2.34** (Ubuntu 22.04+, RHEL 9+, Debian 12+): pip selects
  `manylinux_2_34_x86_64`.
- **Alpine / musl >= 1.2**: pip selects `musllinux_1_2_x86_64`.
- **Windows x64**: pip selects `win_amd64`.
- All three are `py3-none-*`, so the Python minor version never affects
  selection.
- A glibc host older than 2.34 selects neither Linux wheel (musllinux is
  musl-only, `manylinux_2_34` is too new) and falls back to the sdist. That
  is the accepted gap of section 2; the static musl binary is the out-of-band
  fallback.

### 5. Binary layout and `pilotwave-bins`

maturin writes the binaries to `.data/scripts/`, which pip maps to the
virtualenv's `bin/` on Unix and `Scripts/` on Windows. Because the binaries
have no external shared-library dependencies, maturin uses the direct
(non-shim) path, so the Windows artifacts are real PE files, not Python
wrappers:

- Unix: `.venv/bin/pilotwave-email`, `.venv/bin/pilotwave-image`,
  `.venv/bin/pilotwave-html`.
- Windows: `.venv/Scripts/pilotwave-email.exe`,
  `.venv/Scripts/pilotwave-image.exe`, `.venv/Scripts/pilotwave-html.exe`.

`pilotwave-bins` does not change shape: the matrix is expressed entirely in
the build invocation (`--target` plus `--compatibility`), never in the crate.
`--compatibility` is ignored on non-Linux targets; Windows derives
`win_amd64` from the target triple.

### 6. Valid RAM comparisons

- **Valid**: musl vs gnu measured on the same Linux host — same kernel, same
  Postgres, same load, same fixtures, release profile, with idle and drain
  windows per `benchmark/README.md`. This isolates the libc (musl malloc vs
  glibc ptmalloc2, resolver, etc.).
- **Not valid**: comparing Linux RSS with the Windows working set as if they
  were equivalent; the metrics differ. Windows results go in their own table.
- This is guidance for issue #30, not a new measurement mechanism.

### 7. CI jobs per target

Linux cannot be compiled on the Windows development host, so the wheel builds
run where they can produce an honest artifact:

- **gnu wheel**: a Linux job running the `quay.io/pypa/manylinux_2_34_x86_64`
  container (install Rust + maturin inside), build with
  `--compatibility manylinux_2_34 --auditwheel check`, then a `--help` smoke
  run of the three binaries inside the container.
- **musl wheel**: a Linux job on `ubuntu-latest` with `musl-tools` and the
  `x86_64-unknown-linux-musl` target, build with `--compatibility
  musllinux_1_2 --auditwheel check`, then smoke (static musl binaries run
  natively on the Linux runner).
- **windows wheel**: the existing `windows-latest` job
  (`just build-install` + `just build-release-windows`).
- Native unit tests already run on `ubuntu-latest` (gnu) and `windows-latest`
  (msvc); adding musl unit tests is left to issue #23.

## Alternatives considered

- **manylinux_2_28 (glibc 2.28, AlmaLinux 8)**: adds RHEL 8, Ubuntu 20.04 and
  Debian 11 to the pip-installable set, and the image is stable rather than
  ALPHA. Rejected: those hosts are in their maintenance tail and mostly
  cannot run Python 3.14; the AlmaLinux 8 base has a shorter remaining
  support window; and musl already covers the constrained/old case. (This was
  the originally-hypothesized floor.)
- **manylinux2014 / manylinux_2_17 (glibc 2.17, CentOS 7)**: maximum pip
  coverage. Rejected: the CentOS 7 base image is EOL (June 2024) and uses GCC
  10; the extra hosts (CentOS 7, Ubuntu 18.04, Amazon Linux 2) are EOL or
  cannot run Python 3.14; Rust still supports glibc 2.17, but there is no
  reason to carry the dying long tail on the primary wheel.
- **manylinux_2_31**: no x86_64 image exists (armv7l only) — not an option.
- **ubuntu-latest + auditwheel**: dishonest tag (section 3) — rejected.
- **Drop the gnu wheel and ship musl only**: already decided otherwise. The
  gnu wheel is the native glibc option for mainstream glibc hosts and the
  subject of the musl-vs-gnu RAM benchmark (#30); musl serves Alpine and the
  static/out-of-band fallback.

## Consequences

Positive:

- One wheel per platform serves every Python >= 3.14 (no per-version matrix).
- The gnu wheel is honest: linked against glibc 2.34 and verified by
  auditwheel plus symbol inspection.
- The build matrix is three jobs, each producing exactly one wheel with a
  collision-free, platform-specific filename.

Negative / accepted:

- glibc < 2.34 hosts lose the pip-installable wheel (sdist or static musl
  fallback). Documented in section 2.
- The `manylinux_2_34` image is ALPHA and carries the x86-64-v2 caveat; the
  CI smoke run is the gate, and the fallback to `manylinux_2_28` is a
  one-line change.
- musl native unit tests are not yet in CI (#23); musl is currently
  validated by build + smoke only.

## Decisions this unblocks

- #21 (CI build matrix): the exact `--target`/`--compatibility` pairs and
  wheel tags are now fixed.
- #24 (release workflow): each target produces one artifact; nothing
  architectural about the wheel set is left to decide.
- #25 (wire the matrix into the release): the three wheels and their tags to
  publish in one GitHub Release / PyPI upload are defined.
- #30 (RAM benchmark) and #31 (supported-platform matrix): the comparison
  rules and the support matrix to document.
- #22 (per-platform binary discovery): the layout a discovery helper must
  follow.
