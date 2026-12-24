"""Pilotwave: Django producer layer + Rust workers for email, image and html.

Importing this package must not require Django settings to be configured or
apps to be loaded — Django imports the package while building the app registry.
The public API in :mod:`pilotwave.tasks` is imported explicitly by callers,
or lazily through :func:`__getattr__`.
"""

from importlib.metadata import PackageNotFoundError, version
from typing import Any

__all__ = [
    'email',
    'image_convert',
    'image_crop',
    'image_optimize',
    'image_resize',
    'image_rotate',
    'image_thumbnail',
    'html',
]


def _detect_version() -> str:
    """Return the installed distribution version.

    ``rust/Cargo.toml`` ``[workspace.package].version`` is the single source
    of truth: maturin derives the wheel metadata and filename from it, so the
    version is read from the installed distribution metadata instead of being
    hardcoded here (which would drift, as it did at ``0.1.0``).
    """
    try:
        return version('pilotwave')
    except PackageNotFoundError:  # pragma: no cover - source tree, not installed
        return '0.0.0+unknown'


__version__ = _detect_version()


def __getattr__(name: str) -> Any:
    if name in __all__:
        from pilotwave import tasks

        return getattr(tasks, name)
    raise AttributeError(f'module {__name__!r} has no attribute {name!r}')
