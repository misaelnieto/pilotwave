//! Image task handler (ADR-005 §3.1, §3.3).

use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use image::DynamicImage;
use image::imageops::FilterType;

use pilotwave::ClaimedTask;
use pilotwave::task::{TaskContext, TaskError, TaskHandler, TaskOutcome, WorkerSpec};
use tokio::sync::Semaphore;

use crate::config::ImageConfig;
use crate::payload::{
    self, ConvertTask, CropTask, Fit, ImageFormat, OptimizeTask, ResizeTask, RotateTask,
    ThumbnailTask,
};

pub const TASK_IMAGE_THUMBNAIL: &str = "pilotwave.tasks.image_thumbnail";
pub const TASK_IMAGE_RESIZE: &str = "pilotwave.tasks.image_resize";
pub const TASK_IMAGE_ROTATE: &str = "pilotwave.tasks.image_rotate";
pub const TASK_IMAGE_CROP: &str = "pilotwave.tasks.image_crop";
pub const TASK_IMAGE_CONVERT: &str = "pilotwave.tasks.image_convert";
pub const TASK_IMAGE_OPTIMIZE: &str = "pilotwave.tasks.image_optimize";

pub const IMAGE_TASK_PATHS: &[&str] = &[
    TASK_IMAGE_THUMBNAIL,
    TASK_IMAGE_RESIZE,
    TASK_IMAGE_ROTATE,
    TASK_IMAGE_CROP,
    TASK_IMAGE_CONVERT,
    TASK_IMAGE_OPTIMIZE,
];

pub const FAILURE_UNKNOWN_TASK: &str = "pilotwave_image.unknown_task";
pub const FAILURE_SCHEMA: &str = "pilotwave_image.schema_error";
pub const FAILURE_PATH_POLICY: &str = "pilotwave_image.path_policy_violation";
pub const FAILURE_LIMITS: &str = "pilotwave_image.limit_violation";
pub const FAILURE_PROCESSING: &str = "pilotwave_image.processing_error";
pub const FAILURE_TRANSIENT: &str = "pilotwave_image.transient";
pub const FAILURE_EXHAUSTED: &str = "pilotwave_image.exhausted";

#[derive(Clone)]
pub enum ImageJob {
    Thumbnail(ThumbnailTask),
    Resize(ResizeTask),
    Rotate(RotateTask),
    Crop(CropTask),
    Convert(ConvertTask),
    Optimize(OptimizeTask),
}

pub struct ImageHandler {
    pub config: ImageConfig,
    pub semaphore: Arc<Semaphore>,
}

impl ImageHandler {
    pub fn new(config: ImageConfig) -> Self {
        let permits = config.concurrency.max(1);
        Self {
            config,
            semaphore: Arc::new(Semaphore::new(permits)),
        }
    }
}

impl WorkerSpec for ImageHandler {
    const QUEUE: &'static str = "pilotwave.image";
    const TASK_PATHS: &'static [&'static str] = IMAGE_TASK_PATHS;
    const HEARTBEAT_NAMESPACE: &'static str = "pilotwave.image";
}

impl TaskHandler for ImageHandler {
    async fn handle(
        &self,
        task: &ClaimedTask,
        _ctx: &TaskContext<'_>,
    ) -> Result<TaskOutcome, TaskError> {
        if !IMAGE_TASK_PATHS.contains(&task.task_path.as_str()) {
            return Err(TaskError::permanent(
                FAILURE_UNKNOWN_TASK,
                format!("unsupported task_path: {}", task.task_path),
            ));
        }

        let job = parse_job(&task.task_path, &task.args_kwargs)?;
        let config = self.config.clone();
        let task_id = task.id.clone();
        let semaphore = self.semaphore.clone();

        let permit = semaphore
            .acquire_owned()
            .await
            .map_err(|_| TaskError::Transient {
                code: FAILURE_TRANSIENT,
                exhausted_code: FAILURE_EXHAUSTED,
                detail: "image semaphore closed".to_owned(),
            })?;

        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            process_job(&config, &job, &task_id)
        })
        .await;

        match result {
            Ok(Ok(())) => Ok(TaskOutcome::Success),
            Ok(Err(err)) => Err(err),
            Err(join_err) => Err(TaskError::Transient {
                code: FAILURE_TRANSIENT,
                exhausted_code: FAILURE_EXHAUSTED,
                detail: format!("join error: {join_err}"),
            }),
        }
    }
}

fn parse_job(task_path: &str, raw: &str) -> Result<ImageJob, TaskError> {
    let mk = |e: payload::PayloadError| TaskError::Permanent {
        code: e.code,
        detail: e.detail,
    };
    match task_path {
        TASK_IMAGE_THUMBNAIL => payload::ThumbnailTask::parse(raw)
            .map(ImageJob::Thumbnail)
            .map_err(mk),
        TASK_IMAGE_RESIZE => payload::ResizeTask::parse(raw)
            .map(ImageJob::Resize)
            .map_err(mk),
        TASK_IMAGE_ROTATE => payload::RotateTask::parse(raw)
            .map(ImageJob::Rotate)
            .map_err(mk),
        TASK_IMAGE_CROP => payload::CropTask::parse(raw)
            .map(ImageJob::Crop)
            .map_err(mk),
        TASK_IMAGE_CONVERT => payload::ConvertTask::parse(raw)
            .map(ImageJob::Convert)
            .map_err(mk),
        TASK_IMAGE_OPTIMIZE => payload::OptimizeTask::parse(raw)
            .map(ImageJob::Optimize)
            .map_err(mk),
        _ => Err(TaskError::permanent(
            FAILURE_UNKNOWN_TASK,
            format!("unsupported task_path: {task_path}"),
        )),
    }
}

fn permanent(code: &'static str, detail: String) -> TaskError {
    TaskError::Permanent { code, detail }
}

fn transient(detail: String) -> TaskError {
    TaskError::Transient {
        code: FAILURE_TRANSIENT,
        exhausted_code: FAILURE_EXHAUSTED,
        detail,
    }
}

fn reject_symlink_components(path: &Path) -> Result<(), TaskError> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if pilotwave::fsutil::is_link_like(&meta) => {
                return Err(permanent(
                    FAILURE_PATH_POLICY,
                    format!("symlink component: {}", ancestor.display()),
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(permanent(
                    FAILURE_PATH_POLICY,
                    format!("cannot inspect {}: {err}", ancestor.display()),
                ));
            }
        }
        if ancestor.parent().is_none() {
            break;
        }
    }
    Ok(())
}

fn resolve_input_path(roots: &[PathBuf], raw: &str) -> Result<PathBuf, TaskError> {
    if raw.chars().any(|c| c < ' ' || c == '\u{7f}') {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "input_path contains control characters".into(),
        ));
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "input_path not absolute".into(),
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "input_path contains '..'".into(),
        ));
    }
    reject_symlink_components(path)?;
    let canon = fs::canonicalize(path)
        .map_err(|err| permanent(FAILURE_PATH_POLICY, format!("cannot resolve input: {err}")))?;
    if let Some(reason) = pilotwave::fsutil::windows_unsafe_component(&canon) {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            format!("input_path unsafe: {reason}"),
        ));
    }
    if pilotwave::fsutil::is_denied_system_path(&canon) {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            format!("system path denied: {}", canon.display()),
        ));
    }
    let canon_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|r| fs::canonicalize(r).ok())
        .collect();
    if canon_roots.is_empty() {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "no read roots configured (fail closed)".into(),
        ));
    }
    if !canon_roots
        .iter()
        .any(|r| pilotwave::fsutil::path_within(&canon, r))
    {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            format!("input outside read roots: {raw}"),
        ));
    }
    let meta = fs::metadata(&canon)
        .map_err(|err| permanent(FAILURE_PATH_POLICY, format!("cannot stat input: {err}")))?;
    if !meta.is_file() {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "input is not a regular file".into(),
        ));
    }
    Ok(canon)
}

fn resolve_output_path(roots: &[PathBuf], raw: &str) -> Result<PathBuf, TaskError> {
    if raw.chars().any(|c| c < ' ' || c == '\u{7f}') {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "output_path contains control characters".into(),
        ));
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "output_path not absolute".into(),
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "output_path contains '..'".into(),
        ));
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| permanent(FAILURE_PATH_POLICY, "output_path has no file name".into()))?;
    let parent = path
        .parent()
        .ok_or_else(|| permanent(FAILURE_PATH_POLICY, "output_path has no parent".into()))?;
    reject_symlink_components(parent)?;
    let canon_parent = fs::canonicalize(parent).map_err(|err| {
        permanent(
            FAILURE_PATH_POLICY,
            format!("cannot resolve output parent: {err}"),
        )
    })?;
    if pilotwave::fsutil::is_denied_system_path(&canon_parent) {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            format!("system path denied: {}", canon_parent.display()),
        ));
    }
    let canon_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|r| fs::canonicalize(r).ok())
        .collect();
    if canon_roots.is_empty() {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "no write roots configured (fail closed)".into(),
        ));
    }
    if !canon_roots
        .iter()
        .any(|r| pilotwave::fsutil::path_within(&canon_parent, r))
    {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            format!("output outside write roots: {raw}"),
        ));
    }
    let out = canon_parent.join(file_name);
    if let Some(reason) = pilotwave::fsutil::windows_unsafe_component(&out) {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            format!("output_path unsafe: {reason}"),
        ));
    }
    match fs::symlink_metadata(&out) {
        Ok(meta) if pilotwave::fsutil::is_link_like(&meta) => {
            return Err(permanent(
                FAILURE_PATH_POLICY,
                format!("output is a symlink: {raw}"),
            ));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(permanent(
                FAILURE_PATH_POLICY,
                format!("cannot inspect output: {err}"),
            ));
        }
    }
    Ok(out)
}

fn format_from_path(path: &str) -> Option<ImageFormat> {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .and_then(ImageFormat::parse)
}

fn process_job(config: &ImageConfig, job: &ImageJob, task_id: &str) -> Result<(), TaskError> {
    // Extract raw fields.
    let (input_raw, output_raw, requested_format, quality) = match job {
        ImageJob::Thumbnail(t) => (
            t.input_path.as_str(),
            t.output_path.as_str(),
            t.format,
            t.quality,
        ),
        ImageJob::Resize(t) => (
            t.input_path.as_str(),
            t.output_path.as_str(),
            t.format,
            t.quality,
        ),
        ImageJob::Rotate(t) => (
            t.input_path.as_str(),
            t.output_path.as_str(),
            t.format,
            None,
        ),
        ImageJob::Crop(t) => (
            t.input_path.as_str(),
            t.output_path.as_str(),
            t.format,
            None,
        ),
        ImageJob::Convert(t) => (
            t.input_path.as_str(),
            t.output_path.as_str(),
            Some(t.format),
            t.quality,
        ),
        ImageJob::Optimize(t) => (
            t.input_path.as_str(),
            t.output_path.as_str(),
            t.format,
            t.quality,
        ),
    };

    // format agreement with output extension
    if let Some(f) = requested_format
        && let Some(pf) = format_from_path(output_raw)
        && f != pf
    {
        return Err(permanent(
            FAILURE_SCHEMA,
            "format does not agree with output_path suffix".into(),
        ));
    }

    let input = resolve_input_path(&config.read_roots, input_raw)?;
    let output = resolve_output_path(&config.write_roots, output_raw)?;
    if input == output {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "input_path and output_path must differ".into(),
        ));
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW);
    let mut file = opts
        .open(&input)
        .map_err(|e| transient(format!("open input: {e}")))?;
    let meta = file
        .metadata()
        .map_err(|e| transient(format!("stat input: {e}")))?;
    if !meta.is_file() {
        return Err(permanent(
            FAILURE_PATH_POLICY,
            "input is not a regular file".into(),
        ));
    }
    if meta.len() > config.max_input_bytes {
        return Err(permanent(
            FAILURE_LIMITS,
            format!("input exceeds {} bytes", config.max_input_bytes),
        ));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.read_to_end(&mut bytes)
        .map_err(|e| transient(format!("read input: {e}")))?;

    let in_fmt = image::guess_format(&bytes)
        .map_err(|_| permanent(FAILURE_PROCESSING, "could not detect input format".into()))?;
    let our_in_fmt = match in_fmt {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::WebP => ImageFormat::Webp,
        _ => {
            return Err(permanent(
                FAILURE_PROCESSING,
                "unsupported input format".into(),
            ));
        }
    };

    // decode with limits
    let mut reader = image::ImageReader::new(Cursor::new(&bytes));
    reader = reader
        .with_guessed_format()
        .map_err(|e| permanent(FAILURE_PROCESSING, format!("format detection: {e}")))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(config.max_dimension);
    limits.max_image_height = Some(config.max_dimension);
    limits.max_alloc = Some(config.max_pixels.saturating_mul(4).max(1024 * 1024));
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|e| permanent(FAILURE_PROCESSING, format!("decode failed: {e}")))?;

    if img.width() > config.max_dimension || img.height() > config.max_dimension {
        return Err(permanent(
            FAILURE_LIMITS,
            "decoded image exceeds max dimension".into(),
        ));
    }
    let pixels = img.width() as u64 * img.height() as u64;
    if pixels > config.max_pixels {
        return Err(permanent(
            FAILURE_LIMITS,
            "decoded image exceeds max pixels".into(),
        ));
    }

    let src_w = img.width();
    let src_h = img.height();

    // perform operation
    let out_img = match job {
        ImageJob::Thumbnail(t) => {
            let w = t.width;
            let h = t.height.unwrap_or(t.width);
            if w > config.max_dimension || h > config.max_dimension {
                return Err(permanent(FAILURE_LIMITS, "dimension exceeds limit".into()));
            }
            match t.fit {
                Fit::Contain => img.resize(w, h, FilterType::Lanczos3),
                Fit::Cover => img.resize_to_fill(w, h, FilterType::Lanczos3),
            }
        }
        ImageJob::Resize(t) => {
            // compute target dimensions preserving aspect
            let (mut w, mut h) = match (t.width, t.height) {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) => {
                    let h = ((src_h as f64) * (w as f64) / (src_w as f64)).round() as u32;
                    (w, h.max(1))
                }
                (None, Some(h)) => {
                    let w = ((src_w as f64) * (h as f64) / (src_h as f64)).round() as u32;
                    (w.max(1), h)
                }
                (None, None) => {
                    return Err(permanent(
                        FAILURE_SCHEMA,
                        "resize requires width or height".into(),
                    ));
                }
            };
            if w == 0 {
                w = 1;
            }
            if h == 0 {
                h = 1;
            }
            if w > config.max_dimension || h > config.max_dimension {
                return Err(permanent(FAILURE_LIMITS, "dimension exceeds limit".into()));
            }
            // enlarge handling
            if !t.enlarge {
                if w > src_w {
                    w = src_w;
                }
                if h > src_h {
                    h = src_h;
                }
                if w == 0 {
                    w = 1;
                }
                if h == 0 {
                    h = 1;
                }
            }
            if w == src_w && h == src_h {
                img
            } else {
                match t.fit {
                    Fit::Contain => img.resize(w, h, FilterType::Lanczos3),
                    Fit::Cover => img.resize_to_fill(w, h, FilterType::Lanczos3),
                }
            }
        }
        ImageJob::Rotate(t) => match t.degrees {
            90 => img.rotate90(),
            180 => img.rotate180(),
            270 => img.rotate270(),
            _ => {
                return Err(permanent(
                    FAILURE_SCHEMA,
                    "degrees must be 90, 180, or 270".into(),
                ));
            }
        },
        ImageJob::Crop(t) => {
            let left = t.left;
            let top = t.top;
            let w = t.width;
            let h = t.height;
            if left.saturating_add(w) > src_w || top.saturating_add(h) > src_h {
                return Err(permanent(
                    FAILURE_SCHEMA,
                    "crop rectangle outside source image".into(),
                ));
            }
            if w > config.max_dimension || h > config.max_dimension {
                return Err(permanent(FAILURE_LIMITS, "dimension exceeds limit".into()));
            }
            img.crop_imm(left, top, w, h)
        }
        ImageJob::Convert(_) => img,
        ImageJob::Optimize(_) => img,
    };

    // determine output format
    let out_fmt = match job {
        ImageJob::Convert(t) => t.format,
        ImageJob::Optimize(t) => t.format.unwrap_or(our_in_fmt),
        ImageJob::Thumbnail(t) => t
            .format
            .unwrap_or_else(|| format_from_path(output_raw).unwrap_or(our_in_fmt)),
        ImageJob::Resize(t) => t
            .format
            .unwrap_or_else(|| format_from_path(output_raw).unwrap_or(our_in_fmt)),
        ImageJob::Rotate(t) => t
            .format
            .unwrap_or_else(|| format_from_path(output_raw).unwrap_or(our_in_fmt)),
        ImageJob::Crop(t) => t
            .format
            .unwrap_or_else(|| format_from_path(output_raw).unwrap_or(our_in_fmt)),
    };

    // alpha -> jpeg rejection
    if out_fmt == ImageFormat::Jpeg && out_img.color().has_alpha() {
        return Err(permanent(
            FAILURE_PROCESSING,
            "converting image with alpha to JPEG is not supported".into(),
        ));
    }

    let encoded = encode_image(&out_img, out_fmt, quality_from_job(job, quality))?;
    write_atomic(&output, &encoded, task_id)?;
    Ok(())
}

fn quality_from_job(job: &ImageJob, _default: Option<u8>) -> Option<u8> {
    match job {
        ImageJob::Thumbnail(t) => t.quality,
        ImageJob::Resize(t) => t.quality,
        ImageJob::Rotate(_) => None,
        ImageJob::Crop(_) => None,
        ImageJob::Convert(t) => t.quality,
        ImageJob::Optimize(t) => t.quality,
    }
}

fn encode_image(
    img: &DynamicImage,
    format: ImageFormat,
    quality: Option<u8>,
) -> Result<Vec<u8>, TaskError> {
    let mut buf = Vec::new();
    match format {
        ImageFormat::Png => {
            img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
                .map_err(|e| transient(format!("png encode: {e}")))?;
        }
        ImageFormat::Jpeg => {
            let q = quality.unwrap_or(85);
            if !(1..=100).contains(&q) {
                return Err(permanent(FAILURE_SCHEMA, "quality must be 1..=100".into()));
            }
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, q);
            img.write_with_encoder(enc)
                .map_err(|e| transient(format!("jpeg encode: {e}")))?;
        }
        ImageFormat::Webp => {
            if let Some(q) = quality {
                if !(1..=100).contains(&q) {
                    return Err(permanent(FAILURE_SCHEMA, "quality must be 1..=100".into()));
                }
                let width = img.width();
                let height = img.height();
                let has_alpha = img.color().has_alpha();
                let mut enc = image_webp::WebPEncoder::new(&mut buf);
                let mut params = image_webp::EncoderParams::default();
                params.use_lossy = true;
                params.lossy_quality = q;
                enc.set_params(params);
                let res = if has_alpha {
                    let rgba = img.to_rgba8();
                    enc.encode(rgba.as_raw(), width, height, image_webp::ColorType::Rgba8)
                } else {
                    let rgb = img.to_rgb8();
                    enc.encode(rgb.as_raw(), width, height, image_webp::ColorType::Rgb8)
                };
                res.map_err(|e| transient(format!("webp encode: {e}")))?;
            } else {
                let enc = image::codecs::webp::WebPEncoder::new_lossless(&mut buf);
                img.write_with_encoder(enc)
                    .map_err(|e| transient(format!("webp encode: {e}")))?;
            }
        }
    }
    Ok(buf)
}

fn write_atomic(path: &Path, bytes: &[u8], task_id: &str) -> Result<(), TaskError> {
    let tmp = path.with_extension(format!("pilotwave-tmp-{}-{}", std::process::id(), task_id));
    fs::write(&tmp, bytes).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        transient(format!("write temp: {e}"))
    })?;
    pilotwave::fsutil::rename_replace(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        transient(format!("rename output: {e}"))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::DynamicImage;
    use std::fs;

    fn tempdir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("pw-img-{}-{tag}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Path ready to be embedded in a JSON string literal: Windows
    /// backslashes must be escaped (on Unix this is a no-op).
    fn json_path(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "\\\\")
    }

    fn make_png(path: &Path, w: u32, h: u32) {
        let img = DynamicImage::new_rgba8(w, h);
        img.save(path).unwrap();
    }

    fn base_config(dir: &Path) -> ImageConfig {
        ImageConfig {
            read_roots: vec![dir.to_path_buf()],
            write_roots: vec![dir.to_path_buf()],
            max_input_bytes: 1024 * 1024,
            max_pixels: 10_000,
            max_dimension: 1024,
            concurrency: 2,
        }
    }

    #[test]
    fn resize_contain() {
        let dir = tempdir("resize");
        let input = dir.join("in.png");
        let output = dir.join("out.png");
        make_png(&input, 8, 4);
        let config = base_config(&dir);
        let raw = format!(
            r#"{{"args":[],"kwargs":{{"input_path":"{}","output_path":"{}","width":4}}}}"#,
            json_path(&input),
            json_path(&output)
        );
        let job = parse_job(TASK_IMAGE_RESIZE, &raw).unwrap();
        process_job(&config, &job, "t").unwrap();
        let out = image::open(&output).unwrap();
        assert_eq!(out.width(), 4);
        assert_eq!(out.height(), 2);
    }

    #[test]
    fn thumbnail_cover() {
        let dir = tempdir("thumb");
        let input = dir.join("in.png");
        let output = dir.join("out.png");
        make_png(&input, 8, 4);
        let config = base_config(&dir);
        let raw = format!(
            r#"{{"args":[],"kwargs":{{"input_path":"{}","output_path":"{}","width":4,"height":4,"fit":"cover"}}}}"#,
            json_path(&input),
            json_path(&output)
        );
        let job = parse_job(TASK_IMAGE_THUMBNAIL, &raw).unwrap();
        process_job(&config, &job, "t").unwrap();
        let out = image::open(&output).unwrap();
        assert_eq!(out.width(), 4);
        assert_eq!(out.height(), 4);
    }

    #[test]
    fn rotate() {
        let dir = tempdir("rot");
        let input = dir.join("in.png");
        let output = dir.join("out.png");
        make_png(&input, 3, 5);
        let config = base_config(&dir);
        let raw = format!(
            r#"{{"args":[],"kwargs":{{"input_path":"{}","output_path":"{}","degrees":90}}}}"#,
            json_path(&input),
            json_path(&output)
        );
        let job = parse_job(TASK_IMAGE_ROTATE, &raw).unwrap();
        process_job(&config, &job, "t").unwrap();
        let out = image::open(&output).unwrap();
        assert_eq!(out.width(), 5);
        assert_eq!(out.height(), 3);
    }

    #[test]
    fn crop_outside_rejected() {
        let dir = tempdir("crop");
        let input = dir.join("in.png");
        let output = dir.join("out.png");
        make_png(&input, 4, 4);
        let config = base_config(&dir);
        let raw = format!(
            r#"{{"args":[],"kwargs":{{"input_path":"{}","output_path":"{}","left":2,"top":2,"width":5,"height":1}}}}"#,
            json_path(&input),
            json_path(&output)
        );
        let job = parse_job(TASK_IMAGE_CROP, &raw).unwrap();
        let err = process_job(&config, &job, "t").unwrap_err();
        assert!(matches!(err, TaskError::Permanent { .. }));
    }

    #[test]
    fn convert_alpha_to_jpeg_rejected() {
        let dir = tempdir("conv");
        let input = dir.join("in.png");
        let output = dir.join("out.jpg");
        make_png(&input, 4, 4); // rgba
        let config = base_config(&dir);
        let raw = format!(
            r#"{{"args":[],"kwargs":{{"input_path":"{}","output_path":"{}","format":"jpeg"}}}}"#,
            json_path(&input),
            json_path(&output)
        );
        let job = parse_job(TASK_IMAGE_CONVERT, &raw).unwrap();
        let err = process_job(&config, &job, "t").unwrap_err();
        assert!(matches!(err, TaskError::Permanent { .. }));
    }

    #[test]
    fn path_policy_denies_outside() {
        let dir = tempdir("policy");
        let other = tempdir("other");
        let input = other.join("in.png");
        let output = dir.join("out.png");
        make_png(&input, 2, 2);
        let config = base_config(&dir);
        let raw = format!(
            r#"{{"args":[],"kwargs":{{"input_path":"{}","output_path":"{}","width":1}}}}"#,
            json_path(&input),
            json_path(&output)
        );
        let job = parse_job(TASK_IMAGE_RESIZE, &raw).unwrap();
        let err = process_job(&config, &job, "t").unwrap_err();
        assert!(matches!(err, TaskError::Permanent { .. }));
    }

    #[test]
    fn optimize_preserves_png() {
        let dir = tempdir("opt");
        let input = dir.join("in.png");
        let output = dir.join("out.png");
        make_png(&input, 4, 4);
        let config = base_config(&dir);
        let raw = format!(
            r#"{{"args":[],"kwargs":{{"input_path":"{}","output_path":"{}"}}}}"#,
            json_path(&input),
            json_path(&output)
        );
        let job = parse_job(TASK_IMAGE_OPTIMIZE, &raw).unwrap();
        process_job(&config, &job, "t").unwrap();
        let out = image::open(&output).unwrap();
        assert_eq!(out.width(), 4);
    }

    /// Windows fixture: reserved device names and ADS separators are
    /// rejected by the output policy before any write.
    #[cfg(windows)]
    #[test]
    fn output_policy_rechaza_nombres_reservados_en_windows() {
        let dir = tempdir("reserved");
        for name in ["CON.png", "nul.png", "x.png:stream"] {
            let raw = dir.join(name).to_string_lossy().into_owned();
            let err = resolve_output_path(std::slice::from_ref(&dir), &raw).unwrap_err();
            assert!(
                matches!(err, TaskError::Permanent { .. }),
                "{name}: {err:?}"
            );
        }
    }
}
