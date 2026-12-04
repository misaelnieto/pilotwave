//! Email-specific operational configuration (ADR-005 §3).

use std::path::PathBuf;

/// SMTP and sender configuration for `pilotwave-email`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailConfig {
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_username: Option<String>,
    pub smtp_password: Option<String>,
    pub from_email: String,

    /// Optional path for attachment roots.
    pub attachment_roots: Vec<PathBuf>,
}

impl EmailConfig {
    /// Load email configuration from the shared environment.
    pub fn from_env(env: &pilotwave::config::Env) -> Result<Self, String> {
        let smtp_host = env.required("EMAIL_HOST")?.trim().to_owned();
        if smtp_host.is_empty() {
            return Err("EMAIL_HOST must not be empty".into());
        }
        let smtp_port = match env.get("EMAIL_PORT") {
            Some(raw) => raw
                .parse::<u16>()
                .map_err(|_| format!("EMAIL_PORT must be a TCP port (1-65535), got {raw:?}"))?,
            None => 587,
        };
        if smtp_port == 0 {
            return Err("EMAIL_PORT must be a TCP port (1-65535), got 0".into());
        }
        let _smtp_use_tls = env.boolean("EMAIL_USE_TLS", true)?;
        let smtp_username = env
            .get("EMAIL_HOST_USER")
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        let smtp_password = env
            .get("EMAIL_HOST_PASSWORD")
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        match (&smtp_username, &smtp_password) {
            (Some(_), Some(_)) | (None, None) => {}
            _ => {
                return Err(
                    "EMAIL_HOST_USER and EMAIL_HOST_PASSWORD must both be set or both be absent"
                        .into(),
                );
            }
        }
        let from_email = env.required("DEFAULT_FROM_EMAIL")?;
        if from_email.trim().is_empty() {
            return Err("DEFAULT_FROM_EMAIL must not be empty".into());
        }

        let attachment_roots: Vec<PathBuf> = match env.get("PILOTWAVE_ATTACHMENT_ROOTS") {
            Some(raw) => raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect(),
            None => Vec::new(),
        };
        if attachment_roots.iter().any(|r| !r.is_absolute()) {
            return Err("PILOTWAVE_ATTACHMENT_ROOTS must be absolute paths".into());
        }

        Ok(Self {
            smtp_host,
            smtp_port,
            smtp_username,
            smtp_password,
            from_email,
            attachment_roots,
        })
    }
}
