#!/usr/bin/env python3
"""Version tooling for the Pilotwave release process (ADR-007).

``rust/Cargo.toml`` ``[workspace.package].version`` is the single source of
truth (SSOT). This helper is Python 3.14 standard-library only (``tomllib``,
``urllib``) and runs on Windows and Linux.

Subcommands
------------
``set VERSION``
    Validate a strict ``X.Y.Z`` version, update the Cargo workspace version in
    place (preserving the rest of the file), then refresh ``rust/Cargo.lock``
    with Cargo and ``uv.lock`` with uv. It never edits ``pyproject.toml`` and
    never commits, tags or pushes.

``check [TAG] [--tag TAG] [--require-main] [--check-pypi]``
    Verify that every version copy equals the Cargo workspace version as an
    exact raw string (never PEP 440 equality), that every workspace crate
    inherits the version, that ``pyproject.toml`` derives the version from
    Cargo, and optionally verify the git tag, ``origin/main``, the
    ``CHANGELOG.md`` section and PyPI monotonicity. It never writes files and
    never runs cargo/uv, so it cannot heal the files it verifies.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tomllib
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

# ADR-007 section 1: final releases only, exactly three numeric parts with no
# leading zeroes. ``fullmatch`` plus the explicit whitespace check makes sure
# a trailing newline or surrounding whitespace never slips through.
VERSION_PATTERN = re.compile(r'(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)')
TAG_PATTERN = re.compile(r'v[0-9]+\.[0-9]+\.[0-9]+')

PYPI_PROJECT_URL = 'https://pypi.org/pypi/pilotwave/json'
NETWORK_TIMEOUT_SECONDS = 20

REPO_ROOT = Path(__file__).resolve().parent.parent
CARGO_MANIFEST = Path('rust/Cargo.toml')
CARGO_LOCK = Path('rust/Cargo.lock')
UV_LOCK = Path('uv.lock')
PYPROJECT = Path('pyproject.toml')
CHANGELOG = Path('CHANGELOG.md')


class CheckError(Exception):
    """A release consistency check failed."""


def fail(message: str) -> None:
    sys.stdout.flush()
    print(f'ERROR: {message}', file=sys.stderr)
    raise SystemExit(1)


def validate_version(raw: str) -> str:
    """Return ``raw`` if it is a strict final ``X.Y.Z`` version, else fail."""
    if not isinstance(raw, str):
        fail(f'version must be a string, got {type(raw).__name__}')
    if raw != raw.strip():
        fail(f'version {raw!r} has leading or trailing whitespace')
    if raw.startswith('v') or raw.startswith('V'):
        fail(f"version {raw!r} must not start with 'v' (the tag carries the 'v')")
    if not VERSION_PATTERN.fullmatch(raw):
        fail(
            f'version {raw!r} is not a strict three-part final version '
            '(expected ^(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)$; '
            'no rc/dev/post/local, no leading zeroes)'
        )
    return raw


def load_toml(path: Path) -> dict[str, Any]:
    try:
        with path.open('rb') as fh:
            return tomllib.load(fh)
    except FileNotFoundError:
        fail(f'required file not found: {path}')
    except tomllib.TOMLDecodeError as exc:
        fail(f'cannot parse TOML in {path}: {exc}')
    return {}  # unreachable; keeps type checkers happy


def read_workspace_version(repo: Path) -> str:
    data = load_toml(repo / CARGO_MANIFEST)
    workspace = data.get('workspace')
    if not isinstance(workspace, dict):
        fail(f'{CARGO_MANIFEST} has no [workspace] table')
    package = workspace.get('package')
    if not isinstance(package, dict) or 'version' not in package:
        fail(f'{CARGO_MANIFEST} has no [workspace.package].version')
    raw = package['version']
    if not isinstance(raw, str):
        fail(f'{CARGO_MANIFEST} [workspace.package].version must be a string, got {raw!r}')
    return validate_version(raw)


def discover_workspace_crates(repo: Path) -> list[tuple[str, Path]]:
    """Expand ``[workspace].members`` globs into ``(name, Cargo.toml)`` pairs."""
    workspace_root = repo / 'rust'
    data = load_toml(repo / CARGO_MANIFEST)
    workspace = data.get('workspace')
    if not isinstance(workspace, dict):
        fail(f'{CARGO_MANIFEST} has no [workspace] table')
    members = workspace.get('members')
    if not isinstance(members, list) or not all(isinstance(m, str) for m in members):
        fail(f'{CARGO_MANIFEST} [workspace].members must be a list of patterns')

    crates: dict[str, Path] = {}
    for pattern in members:
        for entry in sorted(workspace_root.glob(pattern)):
            manifest = entry / 'Cargo.toml'
            if not manifest.is_file():
                continue
            crate_data = load_toml(manifest)
            package = crate_data.get('package')
            if not isinstance(package, dict) or not isinstance(package.get('name'), str):
                fail(f'{manifest} has no [package].name')
            name = package['name']
            if name in crates:
                fail(f'duplicate workspace crate {name!r}: {crates[name]} and {manifest}')
            crates[name] = manifest
    if not crates:
        fail(f'no workspace crates found from [workspace].members in {CARGO_MANIFEST}')
    return [(name, crates[name]) for name in sorted(crates)]


def update_workspace_version_in_text(text: str, new_version: str) -> tuple[str, str]:
    """Replace only ``[workspace.package].version`` preserving all other bytes."""
    section_re = re.compile(r'^\s*\[([^\[\]]+)\]\s*(?:#.*)?$')
    version_re = re.compile(r'^(\s*version\s*=\s*)"([^"]*)"(\s*(?:#.*)?)$')

    current_section: str | None = None
    old_version: str | None = None
    replaced = False
    lines = text.splitlines(keepends=True)
    out: list[str] = []
    for line in lines:
        body = line.rstrip('\r\n')
        newline = line[len(body) :]
        header = section_re.match(body)
        if header:
            current_section = header.group(1).strip()
            out.append(line)
            continue
        if current_section == 'workspace.package':
            match = version_re.match(body)
            if match:
                if replaced:
                    fail(f'{CARGO_MANIFEST} has more than one [workspace.package].version entry')
                old_version = match.group(2)
                out.append(f'{match.group(1)}"{new_version}"{match.group(3)}{newline}')
                replaced = True
                continue
        out.append(line)
    if not replaced or old_version is None:
        fail(f'{CARGO_MANIFEST} has no [workspace.package].version entry to update')
    return ''.join(out), old_version


def run_command(argv: list[str], repo: Path) -> None:
    print(f'$ {" ".join(argv)}')
    completed = subprocess.run(argv, cwd=repo)
    if completed.returncode != 0:
        fail(f'command failed with exit code {completed.returncode}: {" ".join(argv)}')


def command_set(args: argparse.Namespace) -> int:
    repo = REPO_ROOT
    version = validate_version(args.version)

    cargo_toml = repo / CARGO_MANIFEST
    try:
        original_bytes = cargo_toml.read_bytes()
    except FileNotFoundError:
        fail(f'required file not found: {cargo_toml}')
    try:
        original_text = original_bytes.decode('utf-8')
    except UnicodeDecodeError as exc:
        fail(f'{cargo_toml} is not valid UTF-8: {exc}')

    new_text, old_version = update_workspace_version_in_text(original_text, version)
    if new_text != original_text:
        # Write bytes directly so existing CRLF/LF line endings stay untouched.
        cargo_toml.write_bytes(new_text.encode('utf-8'))
        print(f'Updated {CARGO_MANIFEST} [workspace.package].version: {old_version} -> {version}')
    else:
        print(f'{CARGO_MANIFEST} [workspace.package].version already {version}')

    # Lockfiles are refreshed by their own tools, never hand-edited.
    run_command(
        ['cargo', 'update', '--workspace', '--offline', '--manifest-path', str(CARGO_MANIFEST)],
        repo,
    )
    run_command(['uv', 'lock'], repo)

    # Verify the two lockfile copies actually picked up the new version.
    rust_lock = load_toml(repo / CARGO_LOCK)
    rust_packages = rust_lock.get('package', [])
    workspace_names = {name for name, _ in discover_workspace_crates(repo)}
    for name in sorted(workspace_names):
        matches = [p for p in rust_packages if isinstance(p, dict) and p.get('name') == name]
        if len(matches) != 1:
            fail(f'{CARGO_LOCK} must contain exactly one entry for workspace crate {name!r}')
        if matches[0].get('version') != version:
            fail(
                f'{CARGO_LOCK} crate {name!r} has version '
                f'{matches[0].get("version")!r}, expected {version!r}'
            )

    check_uv_lock_version(repo, version)
    print(f'Version set to {version} in {CARGO_MANIFEST} and {CARGO_LOCK}')
    print('Not edited: pyproject.toml (version is dynamic from Cargo).')
    print('No git commit, tag or push was performed.')
    return 0


def check_uv_lock_version(repo: Path, version: str) -> None:
    """Check the root ``pilotwave`` uv.lock entry.

    Older uv versions recorded the project version there, so a present value
    must equal the Cargo version as an exact raw string. uv >= 0.6 (see
    astral-sh/uv#10622) omits the ``version`` field for projects with a
    dynamic version, which is the expected shape after ``dynamic = ["version"]``.
    """
    uv_lock = load_toml(repo / UV_LOCK)
    uv_packages = [
        p
        for p in uv_lock.get('package', [])
        if isinstance(p, dict) and p.get('name') == 'pilotwave'
    ]
    if len(uv_packages) != 1:
        fail(f"{UV_LOCK} must contain exactly one root 'pilotwave' entry, found {len(uv_packages)}")
    root = uv_packages[0]
    if 'version' not in root:
        print(
            f"OK  {UV_LOCK} root 'pilotwave' has no recorded version "
            '(uv omits dynamic versions); Cargo remains the SSOT'
        )
        return
    uv_version = root.get('version')
    if not isinstance(uv_version, str):
        fail(f"{UV_LOCK} root 'pilotwave' has a non-string version: {uv_version!r}")
    if uv_version != version:
        fail(
            f"{UV_LOCK} root 'pilotwave' version {uv_version!r} != "
            f'Cargo workspace version {version!r}'
        )
    print(f"OK  {UV_LOCK} root 'pilotwave' = {version}")


def check_workspace_versions(repo: Path) -> str:
    version = read_workspace_version(repo)
    print(f'OK  {CARGO_MANIFEST} [workspace.package].version = {version}')

    # Every member must inherit the workspace version, never override it.
    crates = discover_workspace_crates(repo)
    for name, manifest in crates:
        data = load_toml(manifest)
        package = data.get('package')
        if not isinstance(package, dict):
            fail(f'{manifest} has no [package] table')
        raw = package.get('version')
        if isinstance(raw, str):
            fail(
                f'{manifest} crate {name!r} declares a literal version {raw!r}; '
                'it must inherit version.workspace = true'
            )
        if not (isinstance(raw, dict) and raw.get('workspace') is True):
            fail(f'{manifest} crate {name!r} must declare version.workspace = true (found {raw!r})')
    print(
        'OK  all workspace crates inherit version.workspace = true: '
        + ', '.join(name for name, _ in crates)
    )

    # rust/Cargo.lock: exactly one entry per local crate, raw-string equal.
    rust_lock = load_toml(repo / CARGO_LOCK)
    rust_packages = rust_lock.get('package', [])
    if not isinstance(rust_packages, list):
        fail(f'{CARGO_LOCK} has no [[package]] entries')
    for name, _ in crates:
        matches = [p for p in rust_packages if isinstance(p, dict) and p.get('name') == name]
        if len(matches) != 1:
            fail(f'{CARGO_LOCK} must contain exactly one entry for workspace crate {name!r}')
        locked = matches[0].get('version')
        if not isinstance(locked, str):
            fail(f'{CARGO_LOCK} crate {name!r} has no string version: {locked!r}')
        if locked != version:
            fail(
                f'{CARGO_LOCK} crate {name!r} version {locked!r} != '
                f'Cargo workspace version {version!r}'
            )
    print(
        'OK  '
        + f'{CARGO_LOCK} workspace crates = {version}: '
        + ', '.join(name for name, _ in crates)
    )

    # uv.lock: root editable package. A recorded version must match exactly;
    # modern uv omits it for dynamic-version projects (astral-sh/uv#10622).
    check_uv_lock_version(repo, version)

    # pyproject.toml derives the version from Cargo through maturin.
    pyproject = load_toml(repo / PYPROJECT)
    project = pyproject.get('project')
    if not isinstance(project, dict):
        fail(f'{PYPROJECT} has no [project] table')
    if 'version' in project:
        fail(
            f'{PYPROJECT} [project] still has a static version '
            f'{project["version"]!r}; remove it and use dynamic = ["version"]'
        )
    dynamic = project.get('dynamic')
    if not isinstance(dynamic, list) or 'version' not in dynamic:
        fail(
            f'{PYPROJECT} [project] must declare dynamic = ["version"] '
            f'(found dynamic = {dynamic!r})'
        )
    print(f'OK  {PYPROJECT} [project] has dynamic = {dynamic!r} and no static version')

    return version


def git_output(repo: Path, argv: list[str]) -> tuple[int, str, str]:
    completed = subprocess.run(
        ['git', *argv], cwd=repo, capture_output=True, text=True, encoding='utf-8'
    )
    return completed.returncode, completed.stdout.strip(), completed.stderr.strip()


def check_tag(repo: Path, version: str, tag: str, require_main: bool) -> str:
    if not TAG_PATTERN.fullmatch(tag):
        fail(f'tag {tag!r} is not a release tag: expected ^v[0-9]+\\.[0-9]+\\.[0-9]+$')
    if tag != f'v{version}':
        fail(
            f'tag {tag!r} does not match Cargo workspace version {version!r} '
            f"(expected 'v{version}')"
        )

    # Use the full ref name; the strict tag regex above rejects any shell or
    # git revision syntax before it reaches git.
    rc, out, err = git_output(repo, ['cat-file', '-t', f'refs/tags/{tag}'])
    if rc != 0:
        fail(f'git tag {tag!r} does not exist (git cat-file -t failed: {err or out})')
    if out != 'tag':
        fail(
            f'git tag {tag!r} is not annotated (git cat-file -t returned {out!r}); '
            f'create it with: git tag -a {tag} -m "Release {version}"'
        )

    rc, commit, err = git_output(repo, ['rev-parse', '--verify', f'refs/tags/{tag}^{{commit}}'])
    if rc != 0 or not commit:
        fail(f'cannot resolve peeled commit for tag {tag!r}: {err or "git rev-parse failed"}')
    print(f'OK  git tag {tag} is annotated and peels to commit {commit}')

    # CHANGELOG.md: accept a Keep a Changelog heading (`## [X.Y.Z] ...`) or the
    # historical repository style (`## vX.Y.Z ...`, e.g. `## v1.0.0 (2026-12-07)`).
    # The version token must match exactly after stripping an optional leading
    # `v`; this is never a substring search, so `1.0.0` cannot match `11.0.0`
    # or `1.0.0-rc1`.
    changelog_path = repo / CHANGELOG
    try:
        changelog_text = changelog_path.read_text(encoding='utf-8')
    except FileNotFoundError:
        fail(f'required file not found: {changelog_path}')
    heading_re = re.compile(r'^##\s+(.*?)\s*$')
    found_line: int | None = None
    for lineno, line in enumerate(changelog_text.splitlines(), start=1):
        match = heading_re.match(line)
        if not match:
            continue
        content = match.group(1).strip()
        if content.startswith('['):
            end = content.find(']')
            if end == -1:
                continue
            token = content[1:end].strip()
        else:
            parts = content.split()
            token = parts[0] if parts else ''
        if token in (version, f'v{version}'):
            found_line = lineno
            break
    if found_line is None:
        fail(
            f'{CHANGELOG} has no section for version {version} '
            f"(expected a heading like '## [{version}]' or '## v{version}')"
        )
    print(f'OK  {CHANGELOG} has a section for {version} at line {found_line}')

    if require_main:
        rc, main_commit, err = git_output(repo, ['rev-parse', '--verify', 'origin/main'])
        if rc != 0 or not main_commit:
            fail(
                'cannot resolve origin/main (fetch it first, e.g. '
                "'git fetch origin main:refs/remotes/origin/main'): "
                f'{err or "git rev-parse failed"}'
            )
        if commit != main_commit:
            fail(
                f'tag {tag!r} peels to {commit} but origin/main is {main_commit}; '
                'release tags must point at the current origin/main commit'
            )
        print(f'OK  peeled tag commit == origin/main ({main_commit})')

    return commit


def parse_release_key(raw: str) -> tuple[int, int, int, int, str]:
    """Order PEP 440-ish version strings without the packaging dependency.

    Final ``X.Y.Z`` sorts after a pre-release of the same numeric triple
    (rank 1 vs 0); suffixes are compared as a tie-breaker.
    """
    match = re.match(r'^(\d+)\.(\d+)\.(\d+)(.*)$', raw.strip())
    if not match:
        return (0, 0, 0, 0, raw)
    major, minor, patch, suffix = match.groups()
    if not suffix:
        rank = 1  # final release
    elif suffix.startswith(('.post', 'post', '-post')):
        rank = 2  # post-release sorts after the final release
    else:
        rank = 0  # a/b/rc/dev pre-release sorts before the final release
    return (int(major), int(minor), int(patch), rank, suffix)


def fetch_pypi_project() -> dict[str, Any]:
    request = urllib.request.Request(
        PYPI_PROJECT_URL,
        headers={'Accept': 'application/json', 'User-Agent': 'pilotwave-release-check'},
    )
    try:
        with urllib.request.urlopen(request, timeout=NETWORK_TIMEOUT_SECONDS) as response:
            payload = response.read()
    except urllib.error.HTTPError as exc:
        if exc.code == 404:
            print(f'OK  PyPI project not published yet (HTTP 404 from {PYPI_PROJECT_URL})')
            return {}
        fail(f'PyPI query failed with HTTP {exc.code} for {PYPI_PROJECT_URL}')
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        fail(f'cannot determine PyPI publication state (monotonic guard fails closed): {exc}')
    try:
        data = json.loads(payload)
    except (ValueError, UnicodeDecodeError) as exc:
        fail(f'invalid JSON from {PYPI_PROJECT_URL}: {exc}')
    if not isinstance(data, dict):
        fail(f'unexpected JSON shape from {PYPI_PROJECT_URL}')
    return data


def check_pypi_monotonic(
    version: str, *, peeled_commit: str | None, require_main: bool, repo: Path
) -> None:
    data = fetch_pypi_project()
    releases = data.get('releases')
    if not isinstance(releases, dict):
        print('OK  PyPI reports no releases; monotonic check passes')
        return

    published: list[tuple[tuple[int, int, int, int, str], str]] = []
    for ver, files in releases.items():
        if not isinstance(files, list) or not files:
            continue  # a key with no files was never published
        published.append((parse_release_key(ver), ver))
    if not published:
        print('OK  PyPI has no published files; monotonic check passes')
        return

    highest_key, highest_ver = max(published, key=lambda item: item[0])
    current_key = parse_release_key(version)

    if current_key < highest_key:
        fail(
            f'version {version} is lower than the highest version published on PyPI '
            f'({highest_ver}); refusing non-monotonic release'
        )

    if current_key == highest_key:
        # ADR-007 section 3: rerunning an existing tag is allowed when the
        # version and recorded commit match. The strict <= guard stays in
        # force unless --require-main proved the tag is on origin/main and
        # this exact version already has files on PyPI (a rerun of the
        # highest published version); historical tags such as v1.0.0/v0.5.0
        # fail here in the workflow because their peeled commit is not
        # origin/main, and always fail locally without --require-main.
        existing_files = releases.get(version)
        rerun_on_main = False
        if (
            require_main
            and peeled_commit is not None
            and isinstance(existing_files, list)
            and existing_files
        ):
            rc, main_commit, _ = git_output(repo, ['rev-parse', '--verify', 'origin/main'])
            rerun_on_main = rc == 0 and main_commit == peeled_commit
        if not rerun_on_main:
            fail(
                f'version {version} is not greater than the highest version published on '
                f'PyPI ({highest_ver}); refusing release (use a new higher version, or '
                'rerun an existing release tag whose commit matches origin/main)'
            )
        print(
            f'OK  PyPI monotonic guard: rerun of existing version {version} '
            f'(highest published {highest_ver}) on origin/main commit {peeled_commit}'
        )
        return

    print(f'OK  PyPI monotonic guard: {version} > highest published version {highest_ver}')


def command_check(args: argparse.Namespace) -> int:
    repo = REPO_ROOT
    version = check_workspace_versions(repo)

    tags = [value for value in (args.pos_tag, args.tag) if value is not None]
    if len(tags) == 2 and tags[0] != tags[1]:
        fail(f'conflicting tags given: positional {tags[0]!r} and --tag {tags[1]!r}')
    tag = tags[0] if tags else None

    if args.require_main and tag is None:
        fail('--require-main requires --tag TAG (or a positional TAG)')

    peeled: str | None = None
    if tag is not None:
        peeled = check_tag(repo, version, tag, args.require_main)

    if args.check_pypi:
        check_pypi_monotonic(
            version, peeled_commit=peeled, require_main=args.require_main, repo=repo
        )

    print(f'Release check passed for version {version}' + (f' (tag {tag})' if tag else ''))
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description='Pilotwave release version helper (ADR-007: Cargo is the SSOT).'
    )
    sub = parser.add_subparsers(dest='command', required=True)

    set_parser = sub.add_parser(
        'set', help='Set the Cargo workspace version and refresh the lockfiles.'
    )
    set_parser.add_argument(
        'version', help='Strict final version X.Y.Z (no leading v, no pre-release).'
    )
    set_parser.set_defaults(func=command_set)

    check_parser = sub.add_parser(
        'check', help='Verify version copies, tag, changelog and PyPI monotonicity.'
    )
    check_parser.add_argument(
        'pos_tag',
        nargs='?',
        metavar='TAG',
        help='Optional release tag vX.Y.Z (ergonomic for `just release-check vX.Y.Z`).',
    )
    check_parser.add_argument(
        '--tag', help='Optional release tag vX.Y.Z (alternative to the positional TAG).'
    )
    check_parser.add_argument(
        '--require-main',
        action='store_true',
        help='Assert the peeled tag commit equals origin/main.',
    )
    check_parser.add_argument(
        '--check-pypi',
        action='store_true',
        help='Refuse a version not greater than the highest version published on PyPI.',
    )
    check_parser.set_defaults(func=command_check)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == '__main__':
    sys.exit(main())
