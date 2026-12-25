---
title: Release on tag push (manual tag, automated build, PyPI upload)
type: decision
status: accepted
date: 2026-12-23
---

# Decision 007: Release on tag push (manual tag, automated build, PyPI upload)

## Context

Previous version of the release workflow was triggered from a
`workflow_dispatch`:
- it used `python-semantic-release`
- computed a version from conventional commits and wrote it to
  `pyproject.toml` and `rust/Cargo.toml`,
- did a commit on `main` and created and pushes the tag
- built the musllinux wheel plus the sdist
- published a GitHub Release and uploaded to PyPI under the `pypi` environment.

That chain was not predictable nor idempotent. It mixed versioning, git
writes, building and publishing in one run; after a failure past the tag
there was no safe rerun path. The repository already shows the result:
`v1.0.0` is a final GitHub Release but PyPI `1.0.0` contains only the
musllinux wheel and the sdist, even though ADR-006 defines three wheels
(musl, gnu, Windows); `v0.5.0` is tagged with no GitHub Release and no
PyPI files, and `v0.1.0` is tagged with no GitHub Release. CI already
builds and smoke-tests all three wheels on `ubuntu-latest`,
`windows-latest` and the `manylinux_2_34` container, but the release
workflow does not use the gnu or Windows wheels.

The version lives in the Rust Cargo workspace plus the tag:
`[workspace.package].version` in `rust/Cargo.toml` (what maturin puts in
the wheel metadata and filename, and what clap prints as
`pilotwave-* --version`) and the `vX.Y.Z` git tag.

The decision is to separate the human decision from the automation to
allow predictability:

- the maintainer decides when a version is ready, prepares the bump PR
  and creates the tag by hand;
- the workflow builds the release artifacts and publishes them to PyPI
  and GitHub without bumping, committing or tagging anything.

**The tag push is the approval.** There is no `workflow_dispatch`, no
version input, no `bump_level`, no `dry_run` and no environment approval
click. This ADR records the process; implementation belongs to GH Issues #20
(version tooling), #24 (workflow), #25 (build matrix), #26 (changelog)
and #27 (runbook). As of 2026-12-23 `v1.0.0` is frozen as a legacy
incomplete release: it is not retroactively rebuilt or backfilled, and
the first release under this process ships the full matrix.

## Decision

### 1. Version SSOT and tag verification

`rust/Cargo.toml` `[workspace.package].version` is the single source of
truth. Each workspace crate inherits it with `version.workspace = true`
(`pilotwave`, `pilotwave-bins`, `pilotwave-email`, `pilotwave-image`,
`pilotwave-html`; no crate overrides it). There is no `VERSION` file.
`pyproject.toml` `[project]` drops the static `version` and declares
`dynamic = ["version"]`, so maturin reads the version from Cargo.

| Location | Role |
| --- | --- |
| `rust/Cargo.toml` `[workspace.package].version` | SSOT |
| `pyproject.toml` `[project]` `dynamic = ["version"]` (no static `version`) | consumed by maturin from Cargo for wheel metadata and filename |
| `uv.lock`, `rust/Cargo.lock` | derived lockfile copies |
| tag `vX.Y.Z` | release identity; must match the SSOT |

Maturin natively reads the Cargo workspace version and converts SemVer to
PEP 440 for the wheel filename and metadata; when `[project]` is present,
`version` must be listed in `project.dynamic` for maturin to take it from
Cargo. Since v1 only allows final `X.Y.Z` versions, that conversion is
the identity. The Rust binaries already compile the same version through
`CARGO_PKG_VERSION` (clap's `--version`), and
`python/pilotwave/__init__.py` reads it from the installed distribution
metadata. One number only, no mirror to synchronize.

Most maturin/PyO3 projects inspected (pydantic-core, jiter, watchfiles,
rpds-py, granian, tokenizers, pyoxigraph, maturin itself) use
`dynamic = ["version"]` sourced from Cargo. The rejected alternative,
`pyproject.toml` as SSOT with a Cargo mirror, lets Python-only tooling
read the version without a Rust toolchain, but requires keeping two files
in sync (ruff and uv automate it with rooster, cryptography with a
`release.py` bump script); Cargo as SSOT avoids that drift.

v1 accepts final releases only. Both the version files and the tag follow
one strict shape:

- version: `^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$`
  (three numeric parts, no leading zeroes);
- tag: `v` followed by that exact version (`v1.2.3`);
- the tag is annotated: `git tag -a vX.Y.Z -m "Release X.Y.Z"`.

Pre-releases (`rc`), `dev`, `post` and local versions are rejected (see
section 4). Comparison is by exact string, never PEP 440 object equality:
`Version("1.0") == Version("1.0.0")` would accept drift that Cargo and
the wheel filename do not. Reject leading `v` or whitespace in the files.

`just set-version X.Y.Z` (issue #20):

- validates the strict three-part version;
- updates `rust/Cargo.toml` `[workspace.package].version`;
- refreshes `rust/Cargo.lock` with `cargo update --workspace --offline`,
  never by hand;
- refreshes `uv.lock` with `uv lock`, never by hand (uv omits the root
  `pilotwave` version when the project version is dynamic; lockfiles
  contain unrelated packages with their own versions);
- does not edit `pyproject.toml` (it has no static version) and does not
  commit, tag or push.

`just release-check [TAG]`:

- asserts the version is a strict three-part version and equal as a raw
  string across `rust/Cargo.toml` `[workspace.package].version` and the
  five local workspace entries in `rust/Cargo.lock`, and asserts no crate
  overrides the workspace version; if the root `pilotwave` entry in
  `uv.lock` records a version, it must match too (modern uv omits it for
  dynamic projects);
- asserts `pyproject.toml` declares `dynamic = ["version"]` and has no
  static `[project].version`, so the wheel version is derived from Cargo
  and not a stale static value;
- with `TAG`: asserts the tag matches the strict regex and
  `TAG == "v" + version`; the tag exists and is annotated
  (`git cat-file -t "$TAG"` is `tag`); compares the peeled commit
  `git rev-parse --verify "$TAG^{commit}"`, never the raw tag object; and
  asserts `CHANGELOG.md` has a section for the version (the GitHub
  Release notes source);
- in the release workflow: asserts the peeled tag commit equals
  `origin/main` at the start of the run, records that commit SHA, reads
  the version files from the checked-out tagged tree, and
  refuses a version lower than the highest version ever published on
  PyPI (including yanked ones). An equal version is refused too unless it
  is a rerun of an existing release tag whose peeled commit is
  `origin/main` and that already has files on PyPI. This blocks
  accidentally publishing historical tags such as `v0.5.0` or `v0.1.0`
  while keeping reruns convergent. Rerunning an existing tag is allowed
  only when the version and recorded commit already match.

Checks must not heal the files they verify. `uv run` syncs by default
and `cargo` can rewrite `Cargo.lock` before the check reads it, so CI
runs `release-check` first with non-healing invocations (for example
`uv run --no-sync` or `--locked`, `cargo --locked`, and `[tool.maturin]
locked = true`), and fails if the working tree becomes dirty. The helper
logic is cross-platform Python using only the standard library, called
from `just`, because the development host is Windows and CI runs Linux;
no bash-only scripts.

After the release build, the workflow additionally asserts that the four
artifact filenames carry the version and that a freshly installed wheel
reports the same version from `pilotwave.__version__` and from each
`pilotwave-* --version` binary. The source-tree value of
`__version__` is not meaningful for this check.

### 2. Flow: tag push triggers build and publication

Human procedure, and nothing else:

1. Open the bump PR: run `just set-version X.Y.Z`, move the `Unreleased`
   entries in `CHANGELOG.md` into `## [X.Y.Z] - YYYY-MM-DD`, write the
   release notes. CI must pass; merge to `main`.
2. Create and push the annotated tag on `main`:
   `git tag -a vX.Y.Z -m "Release X.Y.Z"` and
   `git push origin vX.Y.Z`.
3. Done. The maintainer does not dispatch a workflow, type a version
   into a form or approve a deployment.

The workflow triggers on `push` of tags matching `v*`. Jobs:

1. **verify** — validate the tag name and annotation, assert the peeled
   tag commit equals `origin/main` at start and record the commit SHA,
   run `release-check` on the tagged tree, classify the publication
   state (section 3) and refuse non-monotonic versions.
2. **build** — only when PyPI has zero files for the version. Builds
   once from the tagged tree the three wheels from ADR-006 plus the
   sdist, with the version read from that tree's Cargo workspace
   version; each with its own runner/container and smoke test:
   - musl wheel + sdist on `ubuntu-latest` (`just build-release-musl`,
     then `maturin sdist`);
   - gnu wheel inside `quay.io/pypa/manylinux_2_34_x86_64`;
   - Windows wheel on `windows-latest`
     (`just build-release-windows`).

   Each leg uploads a uniquely named artifact (never the same artifact
   name from three jobs). Artifact names are rerun-safe (attempt-scoped
   or overwritten safely). Consumers download with a pattern and
   `merge-multiple`.
3. **draft** — downloads the four distributions, asserts exactly the
   four expected filenames, writes `SHA256SUMS` outside the upload
   directory, and creates or updates a **draft** GitHub Release with the
   four files plus `SHA256SUMS`. The draft is the pre-PyPI store and is
   visible for inspection; it does not announce the release. With no
   checkout, `gh` needs `GH_REPO: ${{ github.repository }}` and
   `GH_TOKEN`.
4. **pypi** — runs on `ubuntu-latest` in the `pypi` environment with
   `id-token: write` (trusted publishing, no PyPI token). Downloads the
   same four files (never rebuilds), checks them against the manifest
   and against the existing files for the version on PyPI (the
   version-specific JSON endpoint; 404 means no files), rejects hash
   mismatches or unexpected extra files, and uploads only the missing
   files with `pypa/gh-action-pypi-publish` (pinned to a full commit
   SHA). Action inputs use kebab-case: `packages-dir`, `skip-existing`,
   `print-hash`. `skip-existing` is used only after the hash
   comparison, never as a substitute for it. PyPI is not atomic across
   files; a failure can leave a partial version, which a rerun
   completes with the same bytes.
5. **finalize** — re-reads the PyPI version JSON with bounded retries
   for cache/CDN staleness, asserts exactly the four filenames with the
   expected SHA256 values, then publishes the draft GitHub Release
   (`gh release edit "$TAG" --draft=false`). Release notes come from the
   version section of `CHANGELOG.md` (`--notes-file`). Do not set
   `--latest` in the same step that un-drafts a release; let GitHub
   derive Latest from version ordering. If the draft is missing while
   PyPI is complete (recovery), finalize creates the Release from the
   canonical files and a regenerated `SHA256SUMS`.

Privileged jobs (`draft`, `pypi`, `finalize`) do not execute repository
code checked out from the tag: only inline shell, `gh`, and the pinned
publish action. Build jobs run code from the tag but with read-only
repository permissions.

Published artifacts, built once and copied byte for byte:

| Artifact | Built on | PyPI | GitHub Release |
| --- | --- | --- | --- |
| `pilotwave-X.Y.Z-py3-none-musllinux_1_2_x86_64.whl` | `ubuntu-latest` | yes | yes |
| `pilotwave-X.Y.Z-py3-none-manylinux_2_34_x86_64.whl` | manylinux container | yes | yes |
| `pilotwave-X.Y.Z-py3-none-win_amd64.whl` | `windows-latest` | yes | yes |
| `pilotwave-X.Y.Z.tar.gz` | `ubuntu-latest` | yes | yes |
| `SHA256SUMS` | draft job | no | yes |

The sdist remains the ADR-006 fallback for glibc < 2.34 and platforms
without a wheel. `SHA256SUMS` is not a distribution and never goes into
the directory uploaded to PyPI.

```mermaid
flowchart TD
    A["Human: bump PR<br/>set-version + CHANGELOG"] --> B["Merge to main"]
    B --> C["Human: annotated tag vX.Y.Z<br/>git push origin vX.Y.Z"]
    C --> D["Workflow on push tag v*"]
    D --> E["verify<br/>tag/version/commit + state + monotonic"]
    E --> F{"PyPI has files<br/>for this version?"}
    F -- no --> G["build once: musl+sdist, gnu, win<br/>smoke tests, unique artifacts"]
    G --> H["draft GitHub Release<br/>4 files + SHA256SUMS"]
    F -- "yes (partial/full)" --> H
    H --> I["pypi environment: compare hashes,<br/>upload only missing files"]
    I --> J["verify PyPI has exact 4 files + hashes"]
    J --> K["publish GitHub Release<br/>create if absent"]
```

### 3. Recovery policy

The state is derived from durable evidence: the recorded tag commit,
the PyPI file set and SHA256 values for the version, and the GitHub
Release state. The workflow is convergent: a rerun commands the
complete set by filling gaps only.

| State | Evidence | Action on rerun |
| --- | --- | --- |
| Nothing | no PyPI files | build allowed; create or replace draft; upload; finalize |
| Draft only | draft assets, zero PyPI files | rebuild allowed; replace draft; continue |
| Partial PyPI | some of the four files present | never rebuild; reuse bytes; upload missing; finalize when complete |
| Full PyPI, unpublished | all four files with expected hashes, draft/unpublished | no build; no upload; finalize/create release |
| Complete | all four files + published release | verify then no-op success |
| Diverged | published release but PyPI incomplete | fail and report; never claim success |

Rules:

- **No rebuild after any PyPI file exists.** The build is not
  byte-reproducible. Reusable bytes come from the unexpired workflow
  artifact, else the draft Release assets, else PyPI for files already
  uploaded (cross-checked against the recorded SHA256 values). Never
  mix sources without matching the manifest; `SHA256SUMS` is attached
  outside `dist/` and verified before upload and before finalization.
- **The draft is append-only once PyPI has a file for the version.**
  Never delete or replace draft assets after the first PyPI upload.
  Workflow artifact retention must cover the same recovery window;
  GitHub artifacts per the workflow's retention setting are the first
  copy, the draft is the durable backup.
- **Unrecoverable partial release.** If a missing file has no surviving
  copy in workflow artifacts, draft assets or PyPI, complete recovery
  is impossible: yank the version on PyPI with a reason, mark the GitHub
  Release notes as withdrawn (keep the tag and Release), and ship a new
  patch version. Yanking is advisory: an exact pin can still install a
  yanked file.
- **Tags never move.** The workflow never creates, moves or deletes a
  tag. If automation fails for a transient reason, rerun the same tag
  (`Re-run all jobs` on that tag run; a fresh run for the same tag must
  use the same commit). A fix that requires another commit ships a new
  patch version instead. A manual break-glass retag is allowed only
  before any PyPI file exists for the version, and is outside the
  automated path; after the first PyPI file it is forbidden. Re-running
  the workflow on a tag that moved past its recorded commit fails.
- **Mismatches fail closed.** A file on PyPI whose SHA256 differs from
  the manifest, or any extra file for the version, stops the run; it is
  never overwritten (PyPI filenames are immutable). A bad published
  release is corrected by yank plus the next patch, not by editing the
  tag.
- **Concurrency.** One workflow-level group `release` with
  `cancel-in-progress: false`: one release at a time. Do not push two
  release tags at once; GitHub replaces the pending run if a second one
  queues. There is no approval wait, so no stale gate can block the
  group; a failure simply ends the run and a rerun resumes from state.

### 4. Pre-releases

v1 does **not** support pre-releases: only `X.Y.Z`, no `rc`/`beta`/
`alpha`/`dev`/`post`.

Reasons:

- PyPI and tags speak PEP 440 (`1.0.1rc1`), while Cargo requires SemVer
  (`1.0.1-rc.1`); supporting `rc` needs a mapping plus a decision about
  what `pilotwave-* --version` prints, so the wheel and binaries would
  otherwise disagree.
- An `rc` on PyPI is immutable as well: each attempt consumes `rcN` and
  it cannot be promoted to the final version because the version is
  compiled into the binaries. The final needs a new build anyway.
- CI builds and smoke-tests the full wheel matrix on every push and
  pull request; the release build is therefore already rehearsed and a
  separate `dry_run` is unnecessary.

Future extension (if ever needed): tag `vX.Y.ZrcN`, Cargo version
`X.Y.Z-rc.N`, explicit `--version` rendering, same workflow, GitHub
Release marked prerelease and never Latest. TestPyPI would require its own
trusted publisher and is not used now.

### 5. `python-semantic-release`

Remove it completely; do not keep it changelog-only.

- Drop the dev dependency, all `[tool.semantic_release*]` blocks, the
  `release` job, version bumping, commit/tag creation and the
  `semantic-release publish` step.
- Conventional commits remain a history convention and an input for the
  human-written changelog, not a version oracle.
- `CHANGELOG.md` follows Keep a Changelog and is edited in the bump PR.
  GitHub Release notes come from the version section of the changelog.
- Changelog-only mode was considered and rejected: semantic-release
  derives entries from tags, so it cannot produce the entry for the
  version being prepared before the tag exists, and it would retain a
  second version-aware configuration that can disagree with the manual
  process.

### 6. Protections, permissions and who can release

Release authority is the ability to push a `v*` tag (currently only
`misaelnieto`). Trusted publishing removes long-lived PyPI tokens, but
account compromise is still the real boundary: use 2FA/passkeys on
GitHub and PyPI with offline recovery codes, and keep the PyPI owner
and trusted-publisher list minimal.

One-time repository configuration (recommended; none of it is
configured today):

- **Tag ruleset for `v*`**: restrict updates, restrict deletions and
  block force pushes (rulesets are the current mechanism; classic tag
  protection is older). Do not leave a permanent admin bypass; a
  pre-publication break-glass is a temporary disable + re-enable,
  recorded in the runbook, and cannot override the workflow's refusal
  once PyPI has a file.
- **`main` protection**: require a pull request and CI status checks to
  merge, block force pushes and restrict deletions. Bump PRs and code
  fixes pass through this gate.
- **Release immutability**: enable it for the repository so published
  Release assets and their tags freeze. It applies to future releases;
  `v1.0.0` remains a legacy mutable release until superseded.
- **Environment `pypi`**: exists only for trusted publishing. Do not
  add required reviewers by default: the manual tag is the approval.
  If a second reviewer exists later, a required reviewer plus "prevent
  self-review" can be enabled. If a deployment branch/tag policy is
  configured, allow tags `v*`; the run ref is the tag push, not `main`.
- **Actions pinning**: pin every third-party action to a full commit SHA
  (including `pypa/gh-action-pypi-publish`) and enable
  `sha_pinning_required` in repository Actions settings.
- **Release concurrency**: workflow-level
  `concurrency: {group: release, cancel-in-progress: false}`; one
  release at a time.

Workflow permissions are least-privilege:

- top-level `permissions: {}`;
- `verify` and build jobs: `contents: read` only (plus action artifact
  permissions needed to upload/download);
- `draft` and `finalize`: `contents: write` (create/edit/upload Release
  assets) and artifact read;
- `pypi`: `id-token: write` for trusted publishing plus artifact read,
  nothing else; isolated from `contents: write` and from executing tag
  code;
- validate the tag name against the strict regex before any use, pass it
  only through `env:` (never interpolate `${{ github.ref_name }}` into a
  `run:` script), quote it and use `--` before positional arguments.

A tag push runs the workflow file from that tagged commit. If the
workflow itself needs a fix, the fix must land in a later tagged commit
(a new patch tag); the existing tag is not moved.

### 7. Migration: what gets removed

From `pyproject.toml`:

- remove the static `[project].version` and add `dynamic = ["version"]`
  to `[project]`, so maturin derives the wheel version from Cargo;
- `"python-semantic-release>=9.0.0"` from `[dependency-groups].dev`;
- `[tool.semantic_release]`;
- `[tool.semantic_release.commit_parser_options]`;
- `[tool.semantic_release.remote]`;
- `[tool.semantic_release.publish]`;
- regenerate `uv.lock`; add `locked = true` to `[tool.maturin]` so release
  builds cannot rewrite `Cargo.lock`.

`rust/Cargo.toml` `[workspace.package].version` is now the SSOT;
`just set-version` updates it plus `rust/Cargo.lock` (and `uv.lock`).
Keep the rest of `[tool.maturin]`.

From `.github/workflows/build-release.yaml`:

- the `workflow_dispatch` trigger and its `bump_level`/`dry_run` inputs;
- the entire `release` job, its semantic-release steps, outputs and
  "Validate push prerequisites";
- every `needs: release` and `if: needs.release.outputs...` gate;
- the checkout of `v${{ needs.release.outputs.version }}` (checkout the
  tag event commit instead);
- the single-target musl build job and version-drift shell block
  (replaced by `just release-check` and the three-target build matrix
  plus sdist);
- the `semantic-release publish` step in `publish-gh` (replaced by
  `gh release` draft/finalize steps);
- the old release notes/changelog automation.

Keep the `pypi` environment and trusted publishing; update the publish
step to kebab-case inputs, the same artifact set and the exact-file-set
verification.

Other cleanups:

- update the `python/pilotwave/__init__.py` docstring that still mentions
  semantic-release;
- update `docs/05-DEVELOPERS/ci-and-build.md` release section (done with
  this ADR);
- `v1.0.0` is frozen as legacy incomplete; `v0.5.0`/`v0.1.0` remain
  historical tags without releases and the monotonic guard prevents
  publishing them;
- clean duplicate `Unreleased` headings in `CHANGELOG.md` in the next
  changelog PR (#26).

## Alternatives considered

- **Keep semantic-release** (full or changelog-only): rejected. It owns
  commit, tag and version; the manual tag is now the intentional human
  decision, and its rerun behavior is not safe.
- **`workflow_dispatch` with a tag input plus approval environment**:
  rejected as extra ceremony and error surface. The environment policy
  keys on the dispatch ref, not the tag; the pushed tag is already an
  explicit human action. Pushing the tag should be enough.
- **Rebuild after approval / GitHub Release before PyPI**: rejected. The
  same built bytes must go to GitHub and PyPI, and GitHub must not
  announce a release that PyPI does not have.
- **`pyproject.toml` as version SSOT with a Cargo mirror**: rejected.
  Python-only tooling could read the version without a Rust toolchain,
  but it requires keeping two files in sync (ruff and uv automate it
  with rooster, cryptography with a `release.py` bump script); Cargo as
  SSOT avoids that drift and maturin reads the Cargo version natively.
- **Keep `dry_run`**: rejected. The CI matrix already builds and
  smoke-tests all targets; a dry-run tag would still create a real-tag
  draft that is indistinguishable from an interrupted release.
- **Automatic retag on failure**: rejected. A moved tag destroys the
  release identity; a fix after publication must be a new patch.
- **rc/TestPyPI in v1**: rejected for the reasons in section 4.

## Consequences

Positive:

- The entire release is two human actions (merge bump PR, push tag);
  no version computation, commit or tag is automated.
- One build, one set of four files, byte-identical on GitHub and PyPI.
- A rerun is convergent: it completes missing uploads or verifies a
  finished release and no-ops; it never rebuilds after PyPI has bytes.
- Tags, PyPI filenames and published Release assets stay immutable; a
  bad release is superseded, not rewritten.
- No approval race, no semantic-release configuration or hidden
  version oracle.
- One version number (Cargo): wheel metadata/filename and binary
  `--version` derive from the same manifest.

Negative / accepted:

- Reading the Python version in pure-Python tooling requires
  Cargo/maturin, or the metadata of an installed distribution.
- Maturin's SemVer to PEP 440 conversion is the identity only for final
  `X.Y.Z` versions (consistent with no pre-releases in v1).
- Pushing a `v*` tag is release authority; there is no preview of the
  built artifacts before PyPI upload. CI tests and the build smoke tests
  are the safety net.
- No undo on PyPI: a bad artifact is yanked and superseded by a patch;
  exact pins can still install yanked files.
- PyPI upload is not atomic across the four files; a failure can briefly
  or durably leave a partial version until a rerun completes it, or
  until it is declared unrecoverable and yanked.
- Pre-releases are not supported in v1.
- `v1.0.0` remains incomplete on PyPI (legacy); the next release is the
  first full-matrix one.
- aarch64 remains parked (#33).

## Decisions this unblocks

This ADR resolves #6. It unblocks:

- #20: `just set-version` / `just release-check` and the CI drift check.
- #24: rewrite `build-release.yaml` as a tag-push workflow with state
  classification and convergent jobs.
- #25: wire the three wheels plus sdist into one GitHub Release and one
  PyPI upload with exact-file-set and hash checks.
- #26: manual changelog and release notes in the bump PR.
- #27: the runbook: bump + tag, rerun/partial recovery, yank and
  supersede, and one-time repository protections.
