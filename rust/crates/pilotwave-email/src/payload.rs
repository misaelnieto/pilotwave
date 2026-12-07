//! Typed payload for `pilotwave.tasks.email` (ADR-005 §3.2).

use serde_json::Value;

/// One email task payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailPayload {
    pub subject: String,
    pub message: String,
    pub from_email: String,
    pub recipient_list: Vec<String>,
    pub fail_silently: bool,
    pub html_message: Option<String>,
    pub attachment_paths: Option<Vec<String>>,
    pub attachment_sizes: Option<Vec<i64>>,
}

/// Payload validation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadError {
    pub code: &'static str,
    pub detail: String,
}

const FAILURE_SCHEMA: &str = "pilotwave_worker.schema_error";

fn err(detail: impl Into<String>) -> PayloadError {
    PayloadError {
        code: FAILURE_SCHEMA,
        detail: detail.into(),
    }
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(default)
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

fn req_string(kwargs: &Value, key: &str) -> Result<String, PayloadError> {
    match kwargs.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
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

fn req_bool(kwargs: &Value, key: &str, default: bool) -> Result<bool, PayloadError> {
    match kwargs.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(err(format!("{key} must be a boolean"))),
    }
}

fn opt_string_array(kwargs: &Value, key: &str) -> Result<Option<Vec<String>>, PayloadError> {
    match kwargs.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for (i, item) in arr.iter().enumerate() {
                match item.as_str() {
                    Some(s) => out.push(s.to_owned()),
                    None => return Err(err(format!("{key}[{i}] must be a string"))),
                }
            }
            Ok(Some(out))
        }
        Some(_) => Err(err(format!("{key} must be an array or null"))),
    }
}

fn opt_i64_array(kwargs: &Value, key: &str) -> Result<Option<Vec<i64>>, PayloadError> {
    match kwargs.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for (i, item) in arr.iter().enumerate() {
                match item.as_i64() {
                    Some(n) => out.push(n),
                    None => return Err(err(format!("{key}[{i}] must be an integer"))),
                }
            }
            Ok(Some(out))
        }
        Some(_) => Err(err(format!("{key} must be an array or null"))),
    }
}

impl EmailPayload {
    pub fn parse(raw: &str) -> Result<Self, PayloadError> {
        let kwargs = parse_envelope(raw)?;
        check_known_keys(
            &kwargs,
            &[
                "subject",
                "message",
                "from_email",
                "recipient_list",
                "fail_silently",
                "html_message",
                "attachment_paths",
                "attachment_sizes",
            ],
        )?;

        let subject = req_string(&kwargs, "subject")?;
        let message = req_string(&kwargs, "message")?;
        let from_email = req_string(&kwargs, "from_email")?;
        let fail_silently = req_bool(&kwargs, "fail_silently", false)?;

        let recipient_list = match kwargs.get("recipient_list") {
            Some(Value::Array(arr)) => {
                let mut out = Vec::with_capacity(arr.len());
                for (i, item) in arr.iter().enumerate() {
                    match item.as_str() {
                        Some(s) => out.push(s.to_owned()),
                        None => return Err(err(format!("recipient_list[{i}] must be a string"))),
                    }
                }
                out
            }
            Some(_) => return Err(err("recipient_list must be an array")),
            None => return Err(err("missing recipient_list")),
        };
        if recipient_list.is_empty() {
            return Err(err("recipient_list must not be empty"));
        }

        let html_message = opt_string(&kwargs, "html_message")?;

        // Body size limits (configurable).
        let max_message = env_usize("PILOTWAVE_EMAIL_MAX_MESSAGE_BYTES", 1024 * 1024);
        if message.len() > max_message {
            return Err(err("message too large"));
        }
        if let Some(html) = &html_message {
            let max_html = env_usize("PILOTWAVE_EMAIL_MAX_HTML_MESSAGE_BYTES", 1024 * 1024);
            if html.len() > max_html {
                return Err(err("html_message too large"));
            }
        }

        let attachment_paths = opt_string_array(&kwargs, "attachment_paths")?;
        let attachment_sizes = opt_i64_array(&kwargs, "attachment_sizes")?;

        if attachment_paths.is_some() != attachment_sizes.is_some() {
            return Err(err("attachment paths/sizes must be paired"));
        }
        if let (Some(paths), Some(sizes)) = (&attachment_paths, &attachment_sizes)
            && paths.len() != sizes.len()
        {
            return Err(err("attachment paths/sizes must be paired"));
        }

        Ok(Self {
            subject,
            message,
            from_email,
            recipient_list,
            fail_silently,
            html_message,
            attachment_paths,
            attachment_sizes,
        })
    }
}
