//! Typed payloads for the `pilotwave.image` task family (ADR-005 §3.3).

use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageFormat {
    #[default]
    Png,
    Jpeg,
    Webp,
}

impl ImageFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpeg" | "jpg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Fit {
    #[default]
    Contain,
    Cover,
}

impl Fit {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "contain" => Some(Self::Contain),
            "cover" => Some(Self::Cover),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThumbnailTask {
    pub input_path: String,
    pub output_path: String,
    pub width: u32,
    pub height: Option<u32>,
    pub fit: Fit,
    pub format: Option<ImageFormat>,
    pub quality: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResizeTask {
    pub input_path: String,
    pub output_path: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fit: Fit,
    pub enlarge: bool,
    pub format: Option<ImageFormat>,
    pub quality: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RotateTask {
    pub input_path: String,
    pub output_path: String,
    pub degrees: u16,
    pub format: Option<ImageFormat>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CropTask {
    pub input_path: String,
    pub output_path: String,
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    pub format: Option<ImageFormat>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConvertTask {
    pub input_path: String,
    pub output_path: String,
    pub format: ImageFormat,
    pub quality: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptimizeTask {
    pub input_path: String,
    pub output_path: String,
    pub format: Option<ImageFormat>,
    pub quality: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadError {
    pub code: &'static str,
    pub detail: String,
}

const FAILURE_SCHEMA: &str = "pilotwave_image.schema_error";

fn err(detail: impl Into<String>) -> PayloadError {
    PayloadError {
        code: FAILURE_SCHEMA,
        detail: detail.into(),
    }
}

fn string_field(kwargs: &Value, key: &str) -> Result<String, PayloadError> {
    match kwargs.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        Some(Value::String(_)) => Err(err(format!("{key} must be a non-empty string"))),
        Some(_) => Err(err(format!("{key} must be a string"))),
        None => Err(err(format!("missing {key}"))),
    }
}

fn opt_string(kwargs: &Value, key: &str) -> Result<Option<String>, PayloadError> {
    match kwargs.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(err(format!("{key} must be a string or null"))),
    }
}

fn opt_u32(kwargs: &Value, key: &str) -> Result<Option<u32>, PayloadError> {
    match kwargs.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            if let Some(v) = n.as_u64() {
                if v > 0 && v <= u32::MAX as u64 {
                    Ok(Some(v as u32))
                } else {
                    Err(err(format!("{key} must be a positive integer")))
                }
            } else {
                Err(err(format!("{key} must be a positive integer")))
            }
        }
        Some(_) => Err(err(format!("{key} must be an integer or null"))),
    }
}

fn req_u32(kwargs: &Value, key: &str) -> Result<u32, PayloadError> {
    match kwargs.get(key) {
        Some(Value::Number(n)) => {
            if let Some(v) = n.as_u64() {
                if v > 0 && v <= u32::MAX as u64 {
                    Ok(v as u32)
                } else {
                    Err(err(format!("{key} must be a positive integer")))
                }
            } else {
                Err(err(format!("{key} must be a positive integer")))
            }
        }
        Some(_) => Err(err(format!("{key} must be an integer"))),
        None => Err(err(format!("missing {key}"))),
    }
}

fn opt_u8(kwargs: &Value, key: &str) -> Result<Option<u8>, PayloadError> {
    match kwargs.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            if let Some(v) = n.as_u64() {
                if v <= u8::MAX as u64 {
                    Ok(Some(v as u8))
                } else {
                    Err(err(format!("{key} must be 0..=255")))
                }
            } else {
                Err(err(format!("{key} must be an integer")))
            }
        }
        Some(_) => Err(err(format!("{key} must be an integer or null"))),
    }
}

fn parse_format(value: &str) -> Result<ImageFormat, PayloadError> {
    ImageFormat::parse(value).ok_or_else(|| err(format!("unknown format {value:?}")))
}

fn opt_format(kwargs: &Value, key: &str) -> Result<Option<ImageFormat>, PayloadError> {
    match opt_string(kwargs, key)? {
        None => Ok(None),
        Some(v) => Ok(Some(parse_format(&v)?)),
    }
}

fn req_format(kwargs: &Value, key: &str) -> Result<ImageFormat, PayloadError> {
    parse_format(&string_field(kwargs, key)?)
}

fn parse_fit(kwargs: &Value) -> Result<Fit, PayloadError> {
    match kwargs.get("fit") {
        None | Some(Value::Null) => Ok(Fit::Contain),
        Some(Value::String(s)) => Fit::parse(s).ok_or_else(|| err(format!("unknown fit {s:?}"))),
        Some(_) => Err(err("fit must be a string")),
    }
}

fn format_from_path(path: &str) -> Option<ImageFormat> {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .and_then(ImageFormat::parse)
}

fn validate_quality(
    quality: Option<u8>,
    effective: Option<ImageFormat>,
) -> Result<(), PayloadError> {
    if let Some(q) = quality {
        if !(1..=100).contains(&q) {
            return Err(err("quality must be between 1 and 100"));
        }
        match effective {
            Some(ImageFormat::Jpeg) | Some(ImageFormat::Webp) => {}
            _ => return Err(err("quality is only valid for JPEG or WebP output")),
        }
    }
    Ok(())
}

fn validate_output_ext(path: &str) -> Result<(), PayloadError> {
    if format_from_path(path).is_none() {
        return Err(err("output_path must end in .png, .jpg, .jpeg, or .webp"));
    }
    Ok(())
}

fn control_check(s: &str, field: &str) -> Result<(), PayloadError> {
    if s.chars().any(|c| c < ' ' || c == '\u{7f}') {
        return Err(err(format!("{field} must not contain control characters")));
    }
    Ok(())
}

fn parse_envelope(raw: &str) -> Result<Value, PayloadError> {
    let root: Value = serde_json::from_str(raw).map_err(|e| err(format!("invalid JSON: {e}")))?;
    if !root.is_object() {
        return Err(err("payload must be a JSON object"));
    }
    if let Some(args) = root.get("args")
        && (!args.is_array() || !args.as_array().unwrap().is_empty())
    {
        return Err(err("args must be an empty array"));
    }
    let kwargs = root
        .get("kwargs")
        .ok_or_else(|| err("missing kwargs"))?
        .clone();
    if !kwargs.is_object() {
        return Err(err("kwargs must be an object"));
    }
    Ok(kwargs)
}

fn check_known_keys(kwargs: &Value, known: &[&str]) -> Result<(), PayloadError> {
    if let Some(obj) = kwargs.as_object() {
        for key in obj.keys() {
            if !known.contains(&key.as_str()) {
                return Err(err(format!("unknown key: {key}")));
            }
        }
    } else {
        return Err(err("kwargs must be an object"));
    }
    Ok(())
}

impl ThumbnailTask {
    pub fn parse(raw: &str) -> Result<Self, PayloadError> {
        let kwargs = parse_envelope(raw)?;
        check_known_keys(
            &kwargs,
            &[
                "input_path",
                "output_path",
                "width",
                "height",
                "fit",
                "format",
                "quality",
            ],
        )?;
        let input_path = string_field(&kwargs, "input_path")?;
        let output_path = string_field(&kwargs, "output_path")?;
        control_check(&input_path, "input_path")?;
        control_check(&output_path, "output_path")?;
        validate_output_ext(&output_path)?;
        let width = req_u32(&kwargs, "width")?;
        let height = opt_u32(&kwargs, "height")?;
        if let Some(h) = height
            && h == 0
        {
            return Err(err("height must be a positive integer"));
        }
        let fit = parse_fit(&kwargs)?;
        let format = opt_format(&kwargs, "format")?;
        let quality = opt_u8(&kwargs, "quality")?;
        let effective = format.or_else(|| format_from_path(&output_path));
        if let Some(f) = format
            && let Some(pf) = format_from_path(&output_path)
            && f != pf
        {
            return Err(err("format does not agree with output_path suffix"));
        }
        validate_quality(quality, effective)?;
        Ok(Self {
            input_path,
            output_path,
            width,
            height,
            fit,
            format,
            quality,
        })
    }
}

impl ResizeTask {
    pub fn parse(raw: &str) -> Result<Self, PayloadError> {
        let kwargs = parse_envelope(raw)?;
        check_known_keys(
            &kwargs,
            &[
                "input_path",
                "output_path",
                "width",
                "height",
                "fit",
                "enlarge",
                "format",
                "quality",
            ],
        )?;
        let input_path = string_field(&kwargs, "input_path")?;
        let output_path = string_field(&kwargs, "output_path")?;
        control_check(&input_path, "input_path")?;
        control_check(&output_path, "output_path")?;
        validate_output_ext(&output_path)?;
        let width = opt_u32(&kwargs, "width")?;
        let height = opt_u32(&kwargs, "height")?;
        if width.is_none() && height.is_none() {
            return Err(err("image_resize requires at least one of width or height"));
        }
        let fit = parse_fit(&kwargs)?;
        let enlarge = match kwargs.get("enlarge") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(err("enlarge must be a boolean")),
        };
        let format = opt_format(&kwargs, "format")?;
        let quality = opt_u8(&kwargs, "quality")?;
        let effective = format.or_else(|| format_from_path(&output_path));
        if let Some(f) = format
            && let Some(pf) = format_from_path(&output_path)
            && f != pf
        {
            return Err(err("format does not agree with output_path suffix"));
        }
        validate_quality(quality, effective)?;
        Ok(Self {
            input_path,
            output_path,
            width,
            height,
            fit,
            enlarge,
            format,
            quality,
        })
    }
}

impl RotateTask {
    pub fn parse(raw: &str) -> Result<Self, PayloadError> {
        let kwargs = parse_envelope(raw)?;
        check_known_keys(
            &kwargs,
            &["input_path", "output_path", "degrees", "format", "quality"],
        )?;
        let input_path = string_field(&kwargs, "input_path")?;
        let output_path = string_field(&kwargs, "output_path")?;
        control_check(&input_path, "input_path")?;
        control_check(&output_path, "output_path")?;
        validate_output_ext(&output_path)?;
        let degrees = match kwargs.get("degrees") {
            Some(Value::Number(n)) => {
                let v = n
                    .as_u64()
                    .ok_or_else(|| err("degrees must be an integer"))?;
                if v == 90 || v == 180 || v == 270 {
                    v as u16
                } else {
                    return Err(err("degrees must be one of 90, 180, or 270"));
                }
            }
            Some(_) => return Err(err("degrees must be an integer")),
            None => return Err(err("missing degrees")),
        };
        let format = opt_format(&kwargs, "format")?;
        let quality = opt_u8(&kwargs, "quality")?;
        if let Some(f) = format
            && let Some(pf) = format_from_path(&output_path)
            && f != pf
        {
            return Err(err("format does not agree with output_path suffix"));
        }
        validate_quality(quality, format.or_else(|| format_from_path(&output_path)))?;
        Ok(Self {
            input_path,
            output_path,
            degrees,
            format,
        })
    }
}

impl CropTask {
    pub fn parse(raw: &str) -> Result<Self, PayloadError> {
        let kwargs = parse_envelope(raw)?;
        check_known_keys(
            &kwargs,
            &[
                "input_path",
                "output_path",
                "left",
                "top",
                "width",
                "height",
                "format",
                "quality",
            ],
        )?;
        let input_path = string_field(&kwargs, "input_path")?;
        let output_path = string_field(&kwargs, "output_path")?;
        control_check(&input_path, "input_path")?;
        control_check(&output_path, "output_path")?;
        validate_output_ext(&output_path)?;
        // allow 0 for left/top; req_u32 requires >0, so handle separately
        let left = match kwargs.get("left") {
            Some(Value::Number(n)) => {
                let v = n.as_u64().ok_or_else(|| err("left must be an integer"))?;
                if v <= u32::MAX as u64 {
                    v as u32
                } else {
                    return Err(err("left out of range"));
                }
            }
            Some(_) => return Err(err("left must be an integer")),
            None => return Err(err("missing left")),
        };
        let top = match kwargs.get("top") {
            Some(Value::Number(n)) => {
                let v = n.as_u64().ok_or_else(|| err("top must be an integer"))?;
                if v <= u32::MAX as u64 {
                    v as u32
                } else {
                    return Err(err("top out of range"));
                }
            }
            Some(_) => return Err(err("top must be an integer")),
            None => return Err(err("missing top")),
        };
        let width = req_u32(&kwargs, "width")?;
        let height = req_u32(&kwargs, "height")?;
        let format = opt_format(&kwargs, "format")?;
        let quality = opt_u8(&kwargs, "quality")?;
        if let Some(f) = format
            && let Some(pf) = format_from_path(&output_path)
            && f != pf
        {
            return Err(err("format does not agree with output_path suffix"));
        }
        validate_quality(quality, format.or_else(|| format_from_path(&output_path)))?;
        let _ = left;
        let _ = top;
        Ok(Self {
            input_path,
            output_path,
            left,
            top,
            width,
            height,
            format,
        })
    }
}

impl ConvertTask {
    pub fn parse(raw: &str) -> Result<Self, PayloadError> {
        let kwargs = parse_envelope(raw)?;
        check_known_keys(&kwargs, &["input_path", "output_path", "format", "quality"])?;
        let input_path = string_field(&kwargs, "input_path")?;
        let output_path = string_field(&kwargs, "output_path")?;
        control_check(&input_path, "input_path")?;
        control_check(&output_path, "output_path")?;
        validate_output_ext(&output_path)?;
        let format = req_format(&kwargs, "format")?;
        let quality = opt_u8(&kwargs, "quality")?;
        if let Some(pf) = format_from_path(&output_path)
            && format != pf
        {
            return Err(err("format does not agree with output_path suffix"));
        }
        validate_quality(quality, Some(format))?;
        Ok(Self {
            input_path,
            output_path,
            format,
            quality,
        })
    }
}

impl OptimizeTask {
    pub fn parse(raw: &str) -> Result<Self, PayloadError> {
        let kwargs = parse_envelope(raw)?;
        check_known_keys(&kwargs, &["input_path", "output_path", "format", "quality"])?;
        let input_path = string_field(&kwargs, "input_path")?;
        let output_path = string_field(&kwargs, "output_path")?;
        control_check(&input_path, "input_path")?;
        control_check(&output_path, "output_path")?;
        validate_output_ext(&output_path)?;
        let format = opt_format(&kwargs, "format")?;
        let quality = opt_u8(&kwargs, "quality")?;
        let effective = format.or_else(|| format_from_path(&output_path));
        if let Some(f) = format
            && let Some(pf) = format_from_path(&output_path)
            && f != pf
        {
            return Err(err("format does not agree with output_path suffix"));
        }
        validate_quality(quality, effective)?;
        Ok(Self {
            input_path,
            output_path,
            format,
            quality,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thumb_raw(extra: &str) -> String {
        format!(
            r#"{{"args":[],"kwargs":{{"input_path":"/in.png","output_path":"/out.png","width":4{}}}}}"#,
            extra
        )
    }

    #[test]
    fn parse_thumbnail_minimal() {
        let raw = thumb_raw("");
        let t = ThumbnailTask::parse(&raw).unwrap();
        assert_eq!(t.width, 4);
        assert_eq!(t.output_path, "/out.png");
    }

    #[test]
    fn rejects_unknown_key() {
        let raw = thumb_raw(r#","foo":1"#);
        assert!(ThumbnailTask::parse(&raw).is_err());
    }

    #[test]
    fn rejects_non_empty_args() {
        let raw =
            r#"{"args":[1],"kwargs":{"input_path":"/in.png","output_path":"/out.png","width":4}}"#;
        assert!(ThumbnailTask::parse(raw).is_err());
    }

    #[test]
    fn rejects_bad_quality_range() {
        for q in [0i64, 101] {
            let raw = format!(
                r#"{{"args":[],"kwargs":{{"input_path":"/in.png","output_path":"/out.jpg","width":4,"quality":{}}}}}"#,
                q
            );
            assert!(ThumbnailTask::parse(&raw).is_err(), "quality {q}");
        }
    }

    #[test]
    fn rejects_quality_for_png() {
        let raw = r#"{"args":[],"kwargs":{"input_path":"/in.png","output_path":"/out.png","width":4,"quality":80}}"#;
        assert!(ThumbnailTask::parse(raw).is_err());
    }

    #[test]
    fn accepts_webp_quality() {
        let raw = r#"{"args":[],"kwargs":{"input_path":"/in.png","output_path":"/out.webp","width":4,"quality":80}}"#;
        let t = ThumbnailTask::parse(raw).unwrap();
        assert_eq!(t.quality, Some(80));
    }

    #[test]
    fn rejects_missing_required() {
        let raw = r#"{"args":[],"kwargs":{"input_path":"/in.png","output_path":"/out.png"}}"#;
        assert!(ThumbnailTask::parse(raw).is_err());
    }
}
