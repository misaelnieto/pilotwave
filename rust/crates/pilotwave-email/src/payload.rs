//! Typed payload for `pilotwave.tasks.email` (ADR-005 §2.3, §3.2).
//!
//! Producer signature (Python, keyword-only):
//!
//! ```python
//! @task(queue_name="pilotwave.email")
//! def email(
//!     *,
//!     subject: str,
//!     message: str,
//!     from_email: str,
//!     recipient_list: list[str],
//!     fail_silently: bool = False,
//!     html_message: str | None = None,
//! ) -> None: ...
//! ```
//!
//! TODO(implementation): ADR-005 §2.3 — derive `Deserialize` once serde is
//! added, validate headers/bodies/recipients, and reuse the contract rules
//! from the legacy crate's `src/contract.rs`.

/// One email task payload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmailTask {
    pub subject: String,
    pub message: String,
    pub from_email: String,
    pub recipient_list: Vec<String>,
    pub fail_silently: bool,
    pub html_message: Option<String>,
}

impl EmailTask {
    /// Parse a raw `args_kwargs` JSON string.
    ///
    /// TODO(implementation): ADR-005 §2.3 — parse `{"args": [], "kwargs":
    /// {...}}` and fail with a permanent `pilotwave_email.schema_error`.
    pub fn parse(_args_kwargs: &str) -> Result<Self, PayloadError> {
        todo!("TODO(implementation): parse email args_kwargs")
    }
}

/// Payload validation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadError {
    pub code: &'static str,
    pub detail: String,
}
