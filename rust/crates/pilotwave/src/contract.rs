//! Rust side of the boundary contract (see ../../contracts/CONTRACT.md).
//!
//! These constants are the single source of truth for the worker. A change
//! here must be accompanied by a bump in CONTRACT.md and the Python
//! round-trip test.

// Several constants describe the full worker (claim loop, finalization,
// heartbeat). Keep them visible so the contract stays executable
// documentation.
#![allow(dead_code)]

use serde_json::Value;

/// Table owned by `django-tasks-db==0.13.0` (AppConfig label, not module name).
pub const QUEUE_TABLE: &str = "django_tasks_database_dbtaskresult";
/// Table owned by Pilotwave.
pub const HEARTBEAT_TABLE: &str = "pilotwave_heartbeat";

pub const STATUS_READY: &str = "READY";
pub const STATUS_RUNNING: &str = "RUNNING";
pub const STATUS_SUCCESSFUL: &str = "SUCCESSFUL";
pub const STATUS_FAILED: &str = "FAILED";

/// `run_after` value meaning "not deferred" (contract Queue row section).
pub const RUN_AFTER_SENTINEL: &str = "9999-01-01T00:00:00Z";

/// Namespaced heartbeat key for a wave queue.
///
/// In 0.5.0 every wave uses its queue name as the heartbeat key
/// (`pilotwave.email`, `pilotwave.image`, `pilotwave.html`); the legacy
/// `pilotwave_worker` key is no longer written by the wave binaries.
pub fn heartbeat_key(queue: &str) -> String {
    match queue {
        QUEUE_EMAIL => QUEUE_EMAIL.to_owned(),
        QUEUE_IMAGE => QUEUE_IMAGE.to_owned(),
        QUEUE_HTML => QUEUE_HTML.to_owned(),
        _ => queue.to_owned(),
    }
}

/// Email queue: `pilotwave.email`.
pub const QUEUE_EMAIL: &str = "pilotwave.email";
/// Image queue: `pilotwave.image`.
pub const QUEUE_IMAGE: &str = "pilotwave.image";
/// Html queue: `pilotwave.html`.
pub const QUEUE_HTML: &str = "pilotwave.html";
/// Default backend name.
pub const BACKEND_DEFAULT: &str = "pilotwave";
/// Email task path: `pilotwave.tasks.email`.
pub const TASK_EMAIL: &str = "pilotwave.tasks.email";
/// Html task path: `pilotwave.tasks.html`.
pub const TASK_HTML: &str = "pilotwave.tasks.html";
/// Image task paths (image worker).
pub const TASK_IMAGE_THUMBNAIL: &str = "pilotwave.tasks.image_thumbnail";
pub const TASK_IMAGE_RESIZE: &str = "pilotwave.tasks.image_resize";
pub const TASK_IMAGE_ROTATE: &str = "pilotwave.tasks.image_rotate";
pub const TASK_IMAGE_CROP: &str = "pilotwave.tasks.image_crop";
pub const TASK_IMAGE_CONVERT: &str = "pilotwave.tasks.image_convert";
pub const TASK_IMAGE_OPTIMIZE: &str = "pilotwave.tasks.image_optimize";

pub const MAX_FILE_BYTES: u64 = 6 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_ATTACHMENTS: usize = 10;
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
pub const MAX_ARGS_JSON_BYTES: usize = 2 * 1024 * 1024;

pub const FAILURE_HEADER: &str = "pilotwave_worker.header_violation";
pub const FAILURE_PATH_POLICY: &str = "pilotwave_worker.path_policy_violation";
pub const FAILURE_ATTACHMENT_MISSING: &str = "pilotwave_worker.attachment_missing";
pub const FAILURE_SMTP_PERMANENT: &str = "pilotwave_worker.smtp_permanent";
pub const FAILURE_SMTP_EXHAUSTED: &str = "pilotwave_worker.smtp_exhausted";

// Malformed payload errors share one code (`schema_error` kept for
// backwards compatibility with existing FAILED rows and monitors).
// No version gate: any `schema` key, in `kwargs` or at the root, is ignored.

/// `traceback` cap in bytes (contract Failure codes: redaction +
/// truncation to 4096 bytes).
/// Truncated on a char boundary to never split UTF-8.
pub const TRACEBACK_MAX_BYTES: usize = 4096;

/// A validated email payload, ready for the sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailContent {
    pub to: Vec<String>,
    pub from_email: Option<String>,
    pub subject: String,
    pub text_body: Option<String>,
    pub html_body: Option<String>,
    pub attachment_paths: Vec<String>,
    pub attachment_sizes: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractError {
    pub code: &'static str,
    pub detail: String,
}

impl ContractError {
    fn schema(detail: impl Into<String>) -> Self {
        Self {
            code: "pilotwave_worker.schema_error",
            detail: detail.into(),
        }
    }
    fn header(detail: impl Into<String>) -> Self {
        Self {
            code: FAILURE_HEADER,
            detail: detail.into(),
        }
    }
    fn path(detail: impl Into<String>) -> Self {
        Self {
            code: FAILURE_PATH_POLICY,
            detail: detail.into(),
        }
    }
}

/// `to`: single addr-spec, printable ASCII, one `@`, no `<`/`>` or controls.
pub fn is_valid_to(value: &str) -> bool {
    let mut parts = value.split('@');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(local), Some(domain), None) if !local.is_empty() && !domain.is_empty() => {}
        _ => return false,
    }
    value
        .chars()
        .all(|c| matches!(c, '!'..='9' | ';'..='~') && c != '<' && c != '>')
}

/// `subject`: ≤ 500 chars, no controls.
pub fn is_valid_subject(value: &str) -> bool {
    value.chars().count() <= 500
        && !value
            .chars()
            .any(|c| c == '\r' || c == '\n' || c < '\u{20}' || c == '\u{7f}')
}

/// Parse and validate a raw `args_kwargs` JSON string.
///
/// No version gate: a `schema` key is ignored wherever it appears
/// (kept working for old rows that carry one). Only real fields
/// (`to`/`subject`/bodies/attachments) are validated.
pub fn parse_args_kwargs(raw: &str) -> Result<EmailContent, ContractError> {
    if raw.len() > MAX_ARGS_JSON_BYTES {
        return Err(ContractError::schema("args_kwargs too large"));
    }
    let root: Value = serde_json::from_str(raw)
        .map_err(|error| ContractError::schema(format!("invalid JSON: {error}")))?;
    let kwargs = root
        .get("kwargs")
        .ok_or_else(|| ContractError::schema("missing kwargs"))?;

    // Recipients: support `recipient_list` (array) and legacy `to` (string or array).
    let recipients_value = kwargs.get("recipient_list").or_else(|| kwargs.get("to"));
    let to: Vec<String> = match recipients_value {
        Some(Value::String(s)) => {
            if !is_valid_to(s) {
                return Err(ContractError::header(format!("invalid to: {s:?}")));
            }
            vec![s.clone()]
        }
        Some(Value::Array(arr)) => {
            if arr.is_empty() {
                return Err(ContractError::header("recipient_list must not be empty"));
            }
            let mut out = Vec::with_capacity(arr.len());
            for (index, item) in arr.iter().enumerate() {
                let addr = item.as_str().ok_or_else(|| {
                    ContractError::header(format!("invalid recipient at {index}"))
                })?;
                if !is_valid_to(addr) {
                    return Err(ContractError::header(format!(
                        "invalid recipient: {addr:?}"
                    )));
                }
                out.push(addr.to_owned());
            }
            out
        }
        None => return Err(ContractError::header("missing recipient_list")),
        Some(_) => return Err(ContractError::header("recipient_list must be an array")),
    };
    if to.len() > 100 {
        return Err(ContractError::header("too many recipients"));
    }

    let subject = kwargs
        .get("subject")
        .and_then(Value::as_str)
        .ok_or_else(|| ContractError::header("missing subject"))?;
    if !is_valid_subject(subject) {
        return Err(ContractError::header("invalid subject"));
    }

    // from_email: payload sender, optional (fallback to config when absent).
    let from_email = match kwargs.get("from_email") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if !is_valid_to(s) {
                return Err(ContractError::header(format!("invalid from_email: {s:?}")));
            }
            Some(s.clone())
        }
        Some(_) => return Err(ContractError::header("from_email must be a string")),
    };

    // Body fields: support both contract names and Python task names.
    let text_body = match string_field(kwargs, "text_body")? {
        Some(v) => Some(v),
        None => string_field(kwargs, "message")?,
    };
    let html_body = match string_field(kwargs, "html_body")? {
        Some(v) => Some(v),
        None => string_field(kwargs, "html_message")?,
    };
    if text_body.is_none() && html_body.is_none() {
        return Err(ContractError::schema("missing body"));
    }
    if text_body.as_ref().is_some_and(|v| v.len() > MAX_BODY_BYTES)
        || html_body.as_ref().is_some_and(|v| v.len() > MAX_BODY_BYTES)
    {
        return Err(ContractError::schema("body too large"));
    }

    let (attachment_paths, attachment_sizes) = parse_attachments(kwargs)?;
    Ok(EmailContent {
        to,
        from_email,
        subject: subject.to_owned(),
        text_body,
        html_body,
        attachment_paths,
        attachment_sizes,
    })
}

fn string_field(kwargs: &Value, key: &str) -> Result<Option<String>, ContractError> {
    match kwargs.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(ContractError::schema(format!("{key} must be a string"))),
    }
}

fn parse_attachments(kwargs: &Value) -> Result<(Vec<String>, Vec<u64>), ContractError> {
    let (Some(paths), Some(sizes)) = (
        kwargs.get("attachment_paths"),
        kwargs.get("attachment_sizes"),
    ) else {
        return match (
            kwargs.get("attachment_paths"),
            kwargs.get("attachment_sizes"),
        ) {
            (None, None) => Ok((Vec::new(), Vec::new())),
            _ => Err(ContractError::schema(
                "attachment paths/sizes must be paired",
            )),
        };
    };
    let (Some(paths), Some(sizes)) = (paths.as_array(), sizes.as_array()) else {
        return Err(ContractError::schema("attachments must be arrays"));
    };
    if paths.len() != sizes.len() {
        return Err(ContractError::schema("attachment length mismatch"));
    }
    if paths.len() > MAX_ATTACHMENTS {
        return Err(ContractError::path("too many attachments"));
    }

    let mut out_paths = Vec::with_capacity(paths.len());
    let mut out_sizes = Vec::with_capacity(sizes.len());
    let mut total = 0_u64;
    for (index, (path, size)) in paths.iter().zip(sizes).enumerate() {
        let path = path
            .as_str()
            .filter(|value| !value.is_empty() && !value.contains(['\r', '\n', '\0']))
            .ok_or_else(|| ContractError::schema(format!("invalid path at {index}")))?;
        let size = size
            .as_u64()
            .ok_or_else(|| ContractError::schema(format!("invalid size at {index}")))?;
        if size > MAX_FILE_BYTES {
            return Err(ContractError::path("file exceeds per-file cap"));
        }
        total = total.saturating_add(size);
        if total > MAX_TOTAL_BYTES {
            return Err(ContractError::path("attachments exceed total cap"));
        }
        out_paths.push(path.to_owned());
        out_sizes.push(size);
    }
    Ok((out_paths, out_sizes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{
  "args": [],
  "kwargs": {
    "reference": "26f0c9ba-1c4e-4f2a-9d8b-9a0f5e2b7c11",
    "to": "team@example.com",
    "subject": "Nuevo formulario: Contacto",
    "text_body": "Nombre: Ada\nEmail: ada@example.com\nMensaje: Hola",
    "html_body": "<p>Nombre: Ada</p>\n<p>Email: ada@example.com</p>"
  }
}"#;
    const EXAMPLE_ATTACHMENTS: &str = r#"{
  "args": [],
  "kwargs": {
    "reference": "f6a1d3c8-7b2e-4a90-8f31-0c5d2e9b4a77",
    "to": "team@example.com",
    "subject": "Formulario con adjuntos",
    "text_body": "El formulario incluye dos ficheros.",
    "attachment_paths": [
      "/srv/pilotwave/media/form_attachments/3f2a.../evidence.pdf",
      "/srv/pilotwave/media/form_attachments/3f2a.../photo.jpg"
    ],
    "attachment_sizes": [123456, 65432]
  }
}"#;

    #[test]
    fn contract_examples_parse() {
        let content = parse_args_kwargs(EXAMPLE).expect("email-v1.json must be valid");
        assert_eq!(content.to, vec!["team@example.com".to_owned()]);
        assert!(content.text_body.is_some() && content.html_body.is_some());

        let content = parse_args_kwargs(EXAMPLE_ATTACHMENTS).expect("attachments example is valid");
        assert_eq!(content.attachment_sizes, vec![123456, 65432]);
    }

    #[test]
    fn schema_key_is_ignored() {
        // No version gate: rows with, without, or with bogus `schema`
        // (kwargs or root) all parse as long as real fields are valid.
        // Old rows carrying `"schema": 1` keep draining.
        for raw in [
            r#"{"args":[],"kwargs":{"to":"a@b.com","subject":"s","text_body":"x"}}"#,
            r#"{"args":[],"kwargs":{"schema":1,"to":"a@b.com","subject":"s","text_body":"x"}}"#,
            r#"{"schema":1,"args":[],"kwargs":{"to":"a@b.com","subject":"s","text_body":"x"}}"#,
            r#"{"schema":999,"args":[],"kwargs":{"schema":2,"to":"a@b.com","subject":"s","text_body":"x"}}"#,
        ] {
            assert!(parse_args_kwargs(raw).is_ok(), "{raw}");
        }
    }

    #[test]
    fn rejects_bad_headers() {
        let raw = r#"{"args":[],"kwargs":{"to":"a b@c.com","subject":"s","text_body":"x"}}"#;
        assert_eq!(
            parse_args_kwargs(raw).unwrap_err().code,
            "pilotwave_worker.header_violation"
        );
    }

    #[test]
    fn constants_match_contract_sql() {
        assert_eq!(QUEUE_TABLE, "django_tasks_database_dbtaskresult");
        assert_eq!(HEARTBEAT_TABLE, "pilotwave_heartbeat");
        assert_eq!(STATUS_SUCCESSFUL, "SUCCESSFUL");
        assert_eq!(RUN_AFTER_SENTINEL, "9999-01-01T00:00:00Z");
    }

    #[test]
    fn header_helpers_match_python() {
        assert!(is_valid_to("a=b@example.com"));
        assert!(!is_valid_to("a<b@example.com"));
        assert!(!is_valid_to("a b@example.com"));
        assert!(is_valid_subject("Hola"));
        assert!(!is_valid_subject("con\nsalto"));
    }
}
