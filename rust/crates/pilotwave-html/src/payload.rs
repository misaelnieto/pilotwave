//! Typed payload for `pilotwave.tasks.html` (ADR-005 §3.4).

use pilotwave::contract;
use serde_json::Value;

/// One page-rendering task payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlTask {
    pub html: String,
    pub output_path: String,
    pub width: u32,
    pub height: u32,
    pub wait_ms: u64,
    pub timeout_secs: u64,
}

impl Default for HtmlTask {
    fn default() -> Self {
        Self {
            html: String::new(),
            output_path: String::new(),
            width: 1280,
            height: 720,
            wait_ms: 1000,
            timeout_secs: 30,
        }
    }
}

/// Payload validation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadError {
    pub code: &'static str,
    pub detail: String,
}

impl HtmlTask {
    /// Parse a raw `args_kwargs` JSON string.
    pub fn parse(args_kwargs: &str) -> Result<Self, PayloadError> {
        const MAX_HTML_SOURCE_BYTES: usize = 1024 * 1024;
        let schema = |detail: String| PayloadError {
            code: "pilotwave_html.schema_error",
            detail,
        };

        if args_kwargs.len() > contract::MAX_ARGS_JSON_BYTES {
            return Err(schema("args_kwargs too large".into()));
        }
        let root: Value = serde_json::from_str(args_kwargs)
            .map_err(|error| schema(format!("invalid JSON: {error}")))?;
        let kwargs = root
            .get("kwargs")
            .ok_or_else(|| schema("missing kwargs".into()))?;

        // Reject mjml source explicitly.
        if kwargs.get("mjml").is_some() {
            return Err(schema(
                "mjml source is not accepted; render to HTML first".into(),
            ));
        }

        let html = match kwargs.get("html") {
            None | Some(Value::Null) => return Err(schema("missing html".into())),
            Some(Value::String(value)) => value.clone(),
            Some(_) => return Err(schema("html must be a string".into())),
        };
        if html.is_empty() {
            return Err(schema("empty html source".into()));
        }
        if html.len() > MAX_HTML_SOURCE_BYTES {
            return Err(schema("html source too large".into()));
        }

        let output_path = match kwargs.get("output_path") {
            Some(Value::String(value)) => value.clone(),
            None | Some(Value::Null) => return Err(schema("missing output_path".into())),
            Some(_) => return Err(schema("output_path must be a string".into())),
        };
        if output_path.is_empty()
            || output_path
                .chars()
                .any(|c| c == '\r' || c == '\n' || c == '\0')
        {
            return Err(schema("invalid output_path".into()));
        }

        let width = parse_optional_int(args_kwargs, "width", 1280).map_err(schema)?;
        let height = parse_optional_int(args_kwargs, "height", 720).map_err(schema)?;
        let wait_ms = parse_optional_int(args_kwargs, "wait_ms", 1000).map_err(schema)?;
        let timeout_secs = parse_optional_int(args_kwargs, "timeout_secs", 30).map_err(schema)?;

        if width == 0 {
            return Err(schema("width must be positive".into()));
        }
        if height == 0 {
            return Err(schema("height must be positive".into()));
        }
        if wait_ms == 0 {
            return Err(schema("wait_ms must be positive".into()));
        }
        if timeout_secs == 0 {
            return Err(schema("timeout_secs must be positive".into()));
        }

        Ok(Self {
            html,
            output_path,
            width: width as u32,
            height: height as u32,
            wait_ms,
            timeout_secs,
        })
    }
}

fn parse_optional_int(raw: &str, key: &str, default: u64) -> Result<u64, String> {
    let needle = format!("\"{key}\"");
    let Some(idx) = raw.find(&needle) else {
        return Ok(default);
    };
    let rest = &raw[idx + needle.len()..];
    // skip whitespace and colon
    let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ':');
    // if the value is quoted, it's not an integer field we accept
    if rest.starts_with('"') {
        return Err(format!("{key} must be an integer"));
    }
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        // key present but no digits; if key present at all, error
        return Err(format!("{key} must be an integer"));
    }
    rest[..end]
        .parse::<u64>()
        .map_err(|_| format!("{key} must be an integer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_html_payload() {
        let raw = r#"{"args":[],"kwargs":{"html":"<p>x</p>","output_path":"/tmp/out.png","width":800,"height":600,"wait_ms":500,"timeout_secs":10}}"#;
        let p = HtmlTask::parse(raw).unwrap();
        assert_eq!(p.html, "<p>x</p>");
        assert_eq!(p.output_path, "/tmp/out.png");
        assert_eq!(p.width, 800);
        assert_eq!(p.height, 600);
        assert_eq!(p.wait_ms, 500);
        assert_eq!(p.timeout_secs, 10);
    }

    #[test]
    fn parse_defaults() {
        let raw = r#"{"args":[],"kwargs":{"html":"<p>x</p>","output_path":"/tmp/out.png"}}"#;
        let p = HtmlTask::parse(raw).unwrap();
        assert_eq!(p.width, 1280);
        assert_eq!(p.height, 720);
        assert_eq!(p.wait_ms, 1000);
        assert_eq!(p.timeout_secs, 30);
    }

    #[test]
    fn parse_rejects_mjml() {
        let raw = r#"{"args":[],"kwargs":{"mjml":"<mjml/>","output_path":"/tmp/out.png"}}"#;
        assert!(HtmlTask::parse(raw).is_err());
    }

    #[test]
    fn parse_rejects_missing_html() {
        let raw = r#"{"args":[],"kwargs":{"output_path":"/tmp/out.png"}}"#;
        assert!(HtmlTask::parse(raw).is_err());
    }
}
