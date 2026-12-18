"""Structural payload validation: fail before the INSERT, Rust stays final."""

import errno
from types import SimpleNamespace

import pytest
from django.tasks.exceptions import InvalidTask
from django.test import override_settings

from pilotwave.validation import (
    TASK_PATH_EMAIL,
    TASK_PATH_HTML,
    TASK_PATH_IMAGE_CONVERT,
    TASK_PATH_IMAGE_CROP,
    TASK_PATH_IMAGE_OPTIMIZE,
    TASK_PATH_IMAGE_RESIZE,
    TASK_PATH_IMAGE_ROTATE,
    TASK_PATH_IMAGE_THUMBNAIL,
    validate_task_payload,
)

EMAIL_PAYLOAD = {
    'subject': 'Hola',
    'message': 'cuerpo',
    'from_email': 'team@example.com',
    'recipient_list': ['team@example.com'],
}


@pytest.fixture
def roots(tmp_path):
    read = tmp_path / 'read'
    write = tmp_path / 'write'
    html_output = tmp_path / 'html-output'
    for directory in (read, write, html_output):
        directory.mkdir()
    with override_settings(
        PILOTWAVE_IMAGE_READ_ROOTS=[str(read)],
        PILOTWAVE_IMAGE_WRITE_ROOTS=[str(write)],
        PILOTWAVE_OBSCURA_OUTPUT_ROOTS=[str(html_output)],
        PILOTWAVE_IMAGE_MAX_DIMENSION=8192,
        PILOTWAVE_IMAGE_MIN_QUALITY=1,
        PILOTWAVE_IMAGE_MAX_QUALITY=100,
        PILOTWAVE_HTML_MAX_HTML_BYTES=1024 * 1024,
    ):
        yield SimpleNamespace(read=read, write=write, html_output=html_output)


def _image_payload(roots, **overrides):
    payload = {
        'input_path': str(roots.read / 'input.png'),
        'output_path': str(roots.write / 'output.png'),
    }
    payload.update(overrides)
    return payload


def _thumbnail_payload(roots, **overrides):
    payload = _image_payload(roots, width=64)
    payload.update(overrides)
    return payload


def _html_payload(roots, **overrides):
    payload = {
        'html': '<p>x</p>',
        'output_path': str(roots.html_output / 'output.png'),
    }
    payload.update(overrides)
    return payload


def test_email_rejects_missing_required_keyword():
    payload = dict(EMAIL_PAYLOAD)
    del payload['recipient_list']
    with pytest.raises(InvalidTask, match='missing required'):
        validate_task_payload(TASK_PATH_EMAIL, (), payload)


def test_email_rejects_unknown_keyword():
    with pytest.raises(InvalidTask, match='does not accept'):
        validate_task_payload(TASK_PATH_EMAIL, (), {**EMAIL_PAYLOAD, 'bcc': ['x@y.com']})


def test_email_rejects_empty_recipient_list():
    with pytest.raises(InvalidTask, match='non-empty list'):
        validate_task_payload(TASK_PATH_EMAIL, (), {**EMAIL_PAYLOAD, 'recipient_list': []})


def test_email_rejects_bad_address():
    with pytest.raises(InvalidTask, match='addr-spec'):
        validate_task_payload(
            TASK_PATH_EMAIL, (), {**EMAIL_PAYLOAD, 'from_email': 'not-an-address'}
        )


def test_email_rejects_oversized_message(settings):
    settings.PILOTWAVE_EMAIL_MAX_MESSAGE_BYTES = 4
    with pytest.raises(InvalidTask, match='maximum'):
        validate_task_payload(TASK_PATH_EMAIL, (), {**EMAIL_PAYLOAD, 'message': 'too long'})


def test_image_rejects_relative_path(roots):
    with pytest.raises(InvalidTask, match='absolute'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, input_path='relative.png'),
        )


def test_image_rejects_path_outside_read_roots(roots, tmp_path):
    outside = tmp_path / 'outside.png'
    with pytest.raises(InvalidTask, match='outside the roots'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, input_path=str(outside)),
        )


def _symlink_or_skip(target, link, *, target_is_directory=False):
    try:
        link.symlink_to(target, target_is_directory=target_is_directory)
    except OSError as exc:
        if exc.errno in {errno.EPERM, errno.EACCES} or getattr(exc, 'winerror', None) == 1314:
            pytest.skip('creating symlinks requires privileges on this host')
        raise


def test_image_rejects_symlink_component(roots, tmp_path):
    outside = tmp_path / 'outside'
    outside.mkdir()
    _symlink_or_skip(outside, roots.read / 'link', target_is_directory=True)
    with pytest.raises(InvalidTask, match='symlink'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, input_path=str(roots.read / 'link' / 'input.png')),
        )


def test_image_rejects_output_symlink(roots, tmp_path):
    target = tmp_path / 'target.png'
    target.write_bytes(b'')
    _symlink_or_skip(target, roots.write / 'output.png')
    with pytest.raises(InvalidTask, match='symlink'):
        validate_task_payload(TASK_PATH_IMAGE_THUMBNAIL, (), _thumbnail_payload(roots))


def test_image_rejects_missing_output_parent(roots):
    with pytest.raises(InvalidTask, match='parent directory'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, output_path=str(roots.write / 'missing' / 'output.png')),
        )


@pytest.mark.parametrize('quality', [0, 101])
def test_image_rejects_bad_quality(roots, quality):
    with pytest.raises(InvalidTask, match='quality'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, output_path=str(roots.write / 'output.jpg'), quality=quality),
        )


def test_image_rejects_quality_for_png(roots):
    with pytest.raises(InvalidTask, match='only valid for JPEG or WebP'):
        validate_task_payload(TASK_PATH_IMAGE_THUMBNAIL, (), _thumbnail_payload(roots, quality=80))


def test_image_rejects_format_extension_mismatch(roots):
    with pytest.raises(InvalidTask, match='does not agree'):
        validate_task_payload(
            TASK_PATH_IMAGE_CONVERT,
            (),
            _image_payload(roots, format='jpeg'),
        )


def test_image_rejects_unsupported_output_suffix(roots):
    with pytest.raises(InvalidTask, match='must end in'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, output_path=str(roots.write / 'output.bmp')),
        )


def test_image_resize_requires_a_dimension(roots):
    payload = {
        'input_path': str(roots.read / 'input.png'),
        'output_path': str(roots.write / 'output.png'),
    }
    with pytest.raises(InvalidTask, match='at least one'):
        validate_task_payload(TASK_PATH_IMAGE_RESIZE, (), payload)


def test_image_rejects_dimension_above_limit(roots, settings):
    settings.PILOTWAVE_IMAGE_MAX_DIMENSION = 100
    with pytest.raises(InvalidTask, match='at most 100'):
        validate_task_payload(TASK_PATH_IMAGE_THUMBNAIL, (), _thumbnail_payload(roots, width=101))


def test_image_crop_rejects_negative_coordinates(roots):
    payload = {
        'input_path': str(roots.read / 'input.png'),
        'output_path': str(roots.write / 'output.png'),
        'left': -1,
        'top': 0,
        'width': 10,
        'height': 10,
    }
    with pytest.raises(InvalidTask, match='non-negative'):
        validate_task_payload(TASK_PATH_IMAGE_CROP, (), payload)


def test_image_rotate_rejects_unknown_degrees(roots):
    payload = {
        'input_path': str(roots.read / 'input.png'),
        'output_path': str(roots.write / 'output.png'),
        'degrees': 45,
    }
    with pytest.raises(InvalidTask, match='90, 180, or 270'):
        validate_task_payload(TASK_PATH_IMAGE_ROTATE, (), payload)


def test_html_rejects_oversized_html(roots, settings):
    settings.PILOTWAVE_HTML_MAX_HTML_BYTES = 4
    with pytest.raises(InvalidTask, match='maximum'):
        validate_task_payload(TASK_PATH_HTML, (), _html_payload(roots, html='<p>too long</p>'))


def test_html_requires_png_output(roots):
    with pytest.raises(InvalidTask, match='end with .png'):
        validate_task_payload(
            TASK_PATH_HTML,
            (),
            _html_payload(roots, output_path=str(roots.html_output / 'output.jpg')),
        )


def test_html_output_outside_roots(roots, tmp_path):
    with pytest.raises(InvalidTask, match='outside the roots'):
        validate_task_payload(
            TASK_PATH_HTML,
            (),
            _html_payload(roots, output_path=str(tmp_path / 'output.png')),
        )


def test_root_setting_empty_is_fail_closed(roots):
    with (
        override_settings(PILOTWAVE_IMAGE_READ_ROOTS=[]),
        pytest.raises(InvalidTask, match='fail-closed'),
    ):
        validate_task_payload(TASK_PATH_IMAGE_THUMBNAIL, (), _thumbnail_payload(roots))


@pytest.mark.parametrize(
    ('task_path', 'payload_factory'),
    [
        (
            TASK_PATH_IMAGE_THUMBNAIL,
            lambda roots: _thumbnail_payload(roots),
        ),
        (
            TASK_PATH_IMAGE_RESIZE,
            lambda roots: _image_payload(roots, width=64),
        ),
        (
            TASK_PATH_IMAGE_ROTATE,
            lambda roots: _image_payload(roots, degrees=90),
        ),
        (
            TASK_PATH_IMAGE_CROP,
            lambda roots: _image_payload(roots, left=0, top=0, width=10, height=10),
        ),
        (
            TASK_PATH_IMAGE_CONVERT,
            lambda roots: _image_payload(roots, format='png'),
        ),
        (
            TASK_PATH_IMAGE_OPTIMIZE,
            lambda roots: _image_payload(roots),
        ),
    ],
)
def test_valid_image_payloads_pass(roots, task_path, payload_factory):
    validate_task_payload(task_path, (), payload_factory(roots))


def test_valid_html_payload_passes(roots):
    validate_task_payload(TASK_PATH_HTML, (), _html_payload(roots))


def test_valid_email_payload_passes():
    validate_task_payload(TASK_PATH_EMAIL, (), EMAIL_PAYLOAD)


def test_rejects_positional_args():
    with pytest.raises(InvalidTask, match='positional'):
        validate_task_payload(TASK_PATH_EMAIL, (1,), EMAIL_PAYLOAD)


def test_image_rejects_unknown_keyword(roots):
    with pytest.raises(InvalidTask, match='does not accept'):
        validate_task_payload(TASK_PATH_IMAGE_THUMBNAIL, (), _thumbnail_payload(roots, foo=1))


def test_html_rejects_unknown_keyword(roots):
    with pytest.raises(InvalidTask, match='does not accept'):
        validate_task_payload(TASK_PATH_HTML, (), _html_payload(roots, foo=1))


def test_image_rejects_dotdot_path_component(roots):
    with pytest.raises(InvalidTask, match=r'\.\.'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, input_path=str(roots.read / '..' / 'x.png')),
        )


def test_image_rejects_control_chars_in_path(roots):
    with pytest.raises(InvalidTask, match='control'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, input_path=str(roots.read / 'a\x01.png')),
        )


def test_image_rejects_non_absolute_output(roots):
    with pytest.raises(InvalidTask, match='absolute'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, output_path='relative.png'),
        )


def test_image_rejects_quality_below_configured_min(roots, settings):
    settings.PILOTWAVE_IMAGE_MIN_QUALITY = 50
    with pytest.raises(InvalidTask, match='quality must be between 50 and 100'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, output_path=str(roots.write / 'output.jpg'), quality=49),
        )


def test_image_rejects_quality_for_webp(roots):
    # quality range for webp is the same; ensure bad value is rejected
    with pytest.raises(InvalidTask, match='quality'):
        validate_task_payload(
            TASK_PATH_IMAGE_THUMBNAIL,
            (),
            _thumbnail_payload(roots, output_path=str(roots.write / 'output.webp'), quality=0),
        )


def test_fail_closed_empty_write_roots(roots):
    with (
        override_settings(PILOTWAVE_IMAGE_WRITE_ROOTS=[]),
        pytest.raises(InvalidTask, match='fail-closed'),
    ):
        validate_task_payload(TASK_PATH_IMAGE_THUMBNAIL, (), _thumbnail_payload(roots))


def test_fail_closed_empty_html_roots(roots):
    with (
        override_settings(PILOTWAVE_OBSCURA_OUTPUT_ROOTS=[]),
        pytest.raises(InvalidTask, match='fail-closed'),
    ):
        validate_task_payload(TASK_PATH_HTML, (), _html_payload(roots))
