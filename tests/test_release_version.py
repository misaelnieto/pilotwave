"""Tests for scripts/release_version.py (ADR-007 version tooling)."""

import importlib.util
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[1]
SCRIPT_PATH = REPO_ROOT / 'scripts' / 'release_version.py'
VALID_VERSION = '1.2.3'
WORKSPACE_CRATES = ('pilotwave', 'pilotwave-bins')


def load_release_version():
    spec = importlib.util.spec_from_file_location('pilotwave_release_version', SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    previous = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = previous
    return module


@pytest.fixture
def rv():
    return load_release_version()


def write_repo(root: Path, *, version: str = VALID_VERSION) -> None:
    """Create a minimal temporary repo matching the release-check layout."""
    (root / 'rust' / 'crates' / 'pilotwave').mkdir(parents=True)
    (root / 'rust' / 'crates' / 'pilotwave-bins').mkdir(parents=True)

    (root / 'rust' / 'Cargo.toml').write_text(
        f'[workspace]\n'
        f'resolver = "3"\n'
        f'members = ["crates/*"]\n'
        f'\n'
        f'[workspace.package]\n'
        f'version = "{version}"\n'
        f'edition = "2024"\n',
        encoding='utf-8',
        newline='\n',
    )
    for crate in WORKSPACE_CRATES:
        (root / 'rust' / 'crates' / crate / 'Cargo.toml').write_text(
            f'[package]\nname = "{crate}"\nversion.workspace = true\nedition.workspace = true\n',
            encoding='utf-8',
            newline='\n',
        )

    lock_entries = ''.join(
        f'[[package]]\nname = "{crate}"\nversion = "{version}"\n\n' for crate in WORKSPACE_CRATES
    )
    (root / 'rust' / 'Cargo.lock').write_text(
        f'version = 4\n\n{lock_entries}', encoding='utf-8', newline='\n'
    )
    (root / 'uv.lock').write_text(
        'version = 1\n'
        'revision = 5\n'
        '\n'
        '[[package]]\n'
        'name = "pilotwave"\n'
        'source = { editable = "." }\n',
        encoding='utf-8',
        newline='\n',
    )
    (root / 'pyproject.toml').write_text(
        '[project]\nname = "pilotwave"\ndynamic = ["version"]\n',
        encoding='utf-8',
        newline='\n',
    )
    (root / 'CHANGELOG.md').write_text(
        f'# CHANGELOG\n'
        f'\n'
        f'## [Unreleased]\n'
        f'\n'
        f'## [{version}] - 2026-12-23\n'
        f'\n'
        f'### Added\n'
        f'\n'
        f'- Release test.\n',
        encoding='utf-8',
        newline='\n',
    )


def run_git(repo: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(['git', *args], cwd=repo, check=True, capture_output=True, text=True)


@pytest.fixture
def git_repo(tmp_path):
    if shutil.which('git') is None:
        pytest.skip('git is not available')
    write_repo(tmp_path)
    run_git(tmp_path, 'init', '-q')
    run_git(tmp_path, 'config', 'user.email', 'test@example.com')
    run_git(tmp_path, 'config', 'user.name', 'Test User')
    run_git(tmp_path, 'add', '.')
    run_git(tmp_path, 'commit', '-q', '-m', 'initial commit')
    return tmp_path


def commit_sha(repo: Path) -> str:
    return run_git(repo, 'rev-parse', 'HEAD').stdout.strip()


# ---------------------------------------------------------------------------
# Version validation
# ---------------------------------------------------------------------------


@pytest.mark.parametrize('value', ['0.0.0', '1.0.0', '0.5.0', '1.2.3', '10.20.30'])
def test_validate_version_accepts_strict_final_versions(rv, value):
    assert rv.validate_version(value) == value


@pytest.mark.parametrize(
    'value',
    [
        'v1.2.3',
        'V1.2.3',
        ' 1.2.3',
        '1.2.3 ',
        '1.2.3\n',
        '1.2',
        '1.2.3.4',
        '01.2.3',
        '1.02.3',
        '1.2.03',
        '1.2.3-rc1',
        '1.2.3rc1',
        '1.2.3.dev0',
        '1.2.3.post1',
        '1.2.3+local',
        '',
    ],
)
def test_validate_version_rejects_non_strict_values(rv, value):
    with pytest.raises(SystemExit) as exc:
        rv.validate_version(value)
    assert exc.value.code == 1


# ---------------------------------------------------------------------------
# Cargo / pyproject / lockfile consistency
# ---------------------------------------------------------------------------


def test_check_workspace_versions_passes_on_consistent_fixture(rv, tmp_path, capsys):
    write_repo(tmp_path)
    assert rv.check_workspace_versions(tmp_path) == VALID_VERSION
    out = capsys.readouterr().out
    assert 'all workspace crates inherit version.workspace = true' in out
    assert 'dynamic' in out


def test_check_rejects_leading_v_in_cargo_version(rv, tmp_path, capsys):
    write_repo(tmp_path, version='v1.2.3')
    with pytest.raises(SystemExit):
        rv.check_workspace_versions(tmp_path)
    assert "must not start with 'v'" in capsys.readouterr().err


def test_check_detects_cargo_lock_mismatch(rv, tmp_path, capsys):
    write_repo(tmp_path)
    lock = tmp_path / 'rust' / 'Cargo.lock'
    text = lock.read_text(encoding='utf-8')
    lock.write_text(text.replace('version = "1.2.3"', 'version = "1.2"', 1), encoding='utf-8')
    with pytest.raises(SystemExit):
        rv.check_workspace_versions(tmp_path)
    err = capsys.readouterr().err
    assert 'Cargo.lock' in err
    assert "'1.2'" in err


def test_check_detects_uv_lock_mismatch_with_raw_string(rv, tmp_path, capsys):
    write_repo(tmp_path)
    uv_lock = tmp_path / 'uv.lock'
    text = uv_lock.read_text(encoding='utf-8')
    uv_lock.write_text(
        text.replace(
            'name = "pilotwave"\nsource = { editable = "." }',
            'name = "pilotwave"\nversion = "1.2"\nsource = { editable = "." }',
        ),
        encoding='utf-8',
    )
    with pytest.raises(SystemExit):
        rv.check_workspace_versions(tmp_path)
    err = capsys.readouterr().err
    assert 'uv.lock' in err
    assert "'1.2'" in err


def test_check_detects_crate_literal_version_override(rv, tmp_path, capsys):
    write_repo(tmp_path)
    manifest = tmp_path / 'rust' / 'crates' / 'pilotwave' / 'Cargo.toml'
    manifest.write_text(
        manifest.read_text(encoding='utf-8').replace(
            'version.workspace = true', 'version = "1.2.3"'
        ),
        encoding='utf-8',
    )
    with pytest.raises(SystemExit):
        rv.check_workspace_versions(tmp_path)
    assert 'literal version' in capsys.readouterr().err


def test_check_detects_crate_missing_workspace_version(rv, tmp_path, capsys):
    write_repo(tmp_path)
    manifest = tmp_path / 'rust' / 'crates' / 'pilotwave-bins' / 'Cargo.toml'
    manifest.write_text(
        manifest.read_text(encoding='utf-8').replace('version.workspace = true\n', ''),
        encoding='utf-8',
    )
    with pytest.raises(SystemExit):
        rv.check_workspace_versions(tmp_path)
    err = capsys.readouterr().err
    assert 'pilotwave-bins' in err
    assert 'version.workspace = true' in err


def test_check_detects_static_pyproject_version(rv, tmp_path, capsys):
    write_repo(tmp_path)
    pyproject = tmp_path / 'pyproject.toml'
    pyproject.write_text(
        pyproject.read_text(encoding='utf-8').replace(
            'dynamic = ["version"]', 'dynamic = ["version"]\nversion = "1.2.3"'
        ),
        encoding='utf-8',
    )
    with pytest.raises(SystemExit):
        rv.check_workspace_versions(tmp_path)
    assert 'static version' in capsys.readouterr().err


def test_check_detects_missing_dynamic_version(rv, tmp_path, capsys):
    write_repo(tmp_path)
    pyproject = tmp_path / 'pyproject.toml'
    pyproject.write_text(
        pyproject.read_text(encoding='utf-8').replace('dynamic = ["version"]\n', ''),
        encoding='utf-8',
    )
    with pytest.raises(SystemExit):
        rv.check_workspace_versions(tmp_path)
    assert 'dynamic' in capsys.readouterr().err


def test_update_workspace_version_preserves_comments_and_other_tables(rv):
    original = (
        '# header comment\n'
        '[workspace]\n'
        'members = ["crates/*"]\n'
        '\n'
        '[workspace.package]\n'
        'version = "1.0.0" # keep this comment\n'
        'edition = "2024"\n'
        '\n'
        '[dependencies]\n'
        'version = "9.9.9"\n'
    )
    updated, old = rv.update_workspace_version_in_text(original, '2.3.4')
    assert old == '1.0.0'
    assert updated == original.replace(
        'version = "1.0.0" # keep this comment',
        'version = "2.3.4" # keep this comment',
    )


def test_command_check_require_main_requires_tag(rv, tmp_path, monkeypatch, capsys):
    write_repo(tmp_path)
    monkeypatch.setattr(rv, 'REPO_ROOT', tmp_path)
    args = rv.build_parser().parse_args(['check', '--require-main'])
    with pytest.raises(SystemExit) as exc:
        rv.command_check(args)
    assert exc.value.code == 1
    assert '--require-main requires' in capsys.readouterr().err


# ---------------------------------------------------------------------------
# Tag validation
# ---------------------------------------------------------------------------


def test_check_tag_rejects_lightweight_tag(rv, git_repo, capsys):
    run_git(git_repo, 'tag', 'v1.2.3')
    with pytest.raises(SystemExit) as exc:
        rv.check_tag(git_repo, VALID_VERSION, 'v1.2.3', False)
    assert exc.value.code == 1
    assert 'not annotated' in capsys.readouterr().err


def test_check_tag_accepts_annotated_and_returns_peeled_commit(rv, git_repo):
    run_git(git_repo, 'tag', '-a', 'v1.2.3', '-m', 'Release 1.2.3')
    peeled = rv.check_tag(git_repo, VALID_VERSION, 'v1.2.3', False)
    head = commit_sha(git_repo)
    tag_object = run_git(git_repo, 'rev-parse', 'refs/tags/v1.2.3').stdout.strip()
    assert peeled == head
    assert peeled != tag_object
    assert run_git(git_repo, 'cat-file', '-t', 'refs/tags/v1.2.3').stdout.strip() == 'tag'


def test_check_tag_rejects_tag_version_mismatch(rv, git_repo, capsys):
    run_git(git_repo, 'tag', '-a', 'v1.2.4', '-m', 'Release 1.2.4')
    with pytest.raises(SystemExit):
        rv.check_tag(git_repo, VALID_VERSION, 'v1.2.4', False)
    assert 'does not match Cargo workspace version' in capsys.readouterr().err


@pytest.mark.parametrize('tag', ['1.2.3', 'v1.2', 'v1.2.3-rc1', 'v1.2.3;echo pwned', ' v1.2.3'])
def test_check_tag_rejects_invalid_tag_shape(rv, git_repo, tag, capsys):
    with pytest.raises(SystemExit):
        rv.check_tag(git_repo, VALID_VERSION, tag, False)
    assert 'is not a release tag' in capsys.readouterr().err


def test_check_tag_rejects_leading_zero_tag(rv, git_repo, capsys):
    with pytest.raises(SystemExit):
        rv.check_tag(git_repo, VALID_VERSION, 'v01.2.3', False)
    assert 'does not match Cargo workspace version' in capsys.readouterr().err


def test_check_tag_require_main(rv, git_repo, capsys):
    run_git(git_repo, 'tag', '-a', 'v1.2.3', '-m', 'Release 1.2.3')
    head = commit_sha(git_repo)

    with pytest.raises(SystemExit):
        rv.check_tag(git_repo, VALID_VERSION, 'v1.2.3', True)
    assert 'cannot resolve origin/main' in capsys.readouterr().err

    run_git(git_repo, 'update-ref', 'refs/remotes/origin/main', head)
    assert rv.check_tag(git_repo, VALID_VERSION, 'v1.2.3', True) == head

    run_git(git_repo, 'commit', '-q', '--allow-empty', '-m', 'advance main')
    newer = commit_sha(git_repo)
    run_git(git_repo, 'update-ref', 'refs/remotes/origin/main', newer)
    with pytest.raises(SystemExit):
        rv.check_tag(git_repo, VALID_VERSION, 'v1.2.3', True)
    assert 'origin/main' in capsys.readouterr().err


def test_check_tag_changelog_rejects_substring_version(rv, git_repo, capsys):
    changelog = git_repo / 'CHANGELOG.md'
    changelog.write_text(
        changelog.read_text(encoding='utf-8').replace('## [1.2.3]', '## [11.2.3]'),
        encoding='utf-8',
        newline='\n',
    )
    run_git(git_repo, 'add', 'CHANGELOG.md')
    run_git(git_repo, 'commit', '-q', '-m', 'wrong changelog')
    run_git(git_repo, 'tag', '-a', 'v1.2.3', '-m', 'Release 1.2.3')
    with pytest.raises(SystemExit):
        rv.check_tag(git_repo, VALID_VERSION, 'v1.2.3', False)
    assert 'no section for version 1.2.3' in capsys.readouterr().err


# ---------------------------------------------------------------------------
# PyPI monotonic guard
# ---------------------------------------------------------------------------


def test_check_pypi_rejects_lower_and_equal_without_rerun_conditions(rv, monkeypatch, capsys):
    monkeypatch.setattr(
        rv,
        'fetch_pypi_project',
        lambda: {'releases': {'0.5.0': [{'filename': 'x'}], '1.0.0': [{'filename': 'y'}]}},
    )
    with pytest.raises(SystemExit) as exc:
        rv.check_pypi_monotonic('0.4.0', peeled_commit=None, require_main=False, repo=Path('.'))
    assert exc.value.code == 1
    assert 'lower than the highest version published on PyPI (1.0.0)' in capsys.readouterr().err

    with pytest.raises(SystemExit) as exc:
        rv.check_pypi_monotonic('1.0.0', peeled_commit=None, require_main=False, repo=Path('.'))
    assert exc.value.code == 1
    assert (
        'not greater than the highest version published on PyPI (1.0.0)' in capsys.readouterr().err
    )


def test_check_pypi_allows_higher_version(rv, monkeypatch):
    monkeypatch.setattr(
        rv,
        'fetch_pypi_project',
        lambda: {'releases': {'1.0.0': [{'filename': 'x'}]}},
    )
    rv.check_pypi_monotonic('1.0.1', peeled_commit=None, require_main=False, repo=Path('.'))


def test_check_pypi_equal_rerun_only_with_require_main_and_matching_origin_main(rv, monkeypatch):
    monkeypatch.setattr(
        rv,
        'fetch_pypi_project',
        lambda: {'releases': {'1.0.0': [{'filename': 'x'}]}},
    )
    monkeypatch.setattr(rv, 'git_output', lambda repo, argv: (0, 'main-sha', ''))

    with pytest.raises(SystemExit):
        rv.check_pypi_monotonic(
            '1.0.0', peeled_commit='main-sha', require_main=False, repo=Path('.')
        )
    with pytest.raises(SystemExit):
        rv.check_pypi_monotonic(
            '1.0.0', peeled_commit='other-sha', require_main=True, repo=Path('.')
        )
    rv.check_pypi_monotonic('1.0.0', peeled_commit='main-sha', require_main=True, repo=Path('.'))


def test_check_pypi_equal_rejected_when_require_main_but_no_origin_main(rv, monkeypatch):
    monkeypatch.setattr(
        rv,
        'fetch_pypi_project',
        lambda: {'releases': {'1.0.0': [{'filename': 'x'}]}},
    )
    monkeypatch.setattr(
        rv,
        'git_output',
        lambda repo, argv: (128, '', 'fatal: Needed a single revision'),
    )
    with pytest.raises(SystemExit):
        rv.check_pypi_monotonic(
            '1.0.0', peeled_commit='main-sha', require_main=True, repo=Path('.')
        )


def test_check_pypi_no_releases_is_allowed(rv, monkeypatch):
    monkeypatch.setattr(rv, 'fetch_pypi_project', lambda: {})
    rv.check_pypi_monotonic('0.1.0', peeled_commit=None, require_main=False, repo=Path('.'))


def test_fetch_pypi_fails_closed_on_network_error(rv, monkeypatch, capsys):
    def boom(*args, **kwargs):
        raise rv.urllib.error.URLError('offline')

    monkeypatch.setattr(rv.urllib.request, 'urlopen', boom)
    with pytest.raises(SystemExit) as exc:
        rv.fetch_pypi_project()
    assert exc.value.code == 1
    assert 'fails closed' in capsys.readouterr().err
