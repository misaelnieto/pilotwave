//! Rust side of the boundary contract (see ../../contracts/CONTRACT.md).
//!
//! These constants are the single source of truth for the worker. A change
//! here must be accompanied by a bump in CONTRACT.md and the Python
//! round-trip test.

// Several constants describe the full worker (claim loop, finalization,
// heartbeat). Keep them visible so the contract stays executable
// documentation.
#![allow(dead_code)]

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
