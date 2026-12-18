//! Email-specific operational configuration (ADR-005 §3).

use std::path::PathBuf;

/// SMTP and sender configuration for `pilotwave-email`.
#[derive(Clone, PartialEq, Eq)]
pub struct EmailConfig {
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_use_tls: bool,
    pub smtp_username: Option<String>,
    pub smtp_password: Option<String>,
    pub from_email: String,

    /// Optional path for attachment roots.
    pub attachment_roots: Vec<PathBuf>,
}

impl Default for EmailConfig {
    fn default() -> Self {
        Self {
            smtp_host: String::new(),
            smtp_port: 587,
            smtp_use_tls: true,
            smtp_username: None,
            smtp_password: None,
            from_email: String::new(),
            attachment_roots: Vec::new(),
        }
    }
}

impl std::fmt::Debug for EmailConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailConfig")
            .field("smtp_host", &self.smtp_host)
            .field("smtp_port", &self.smtp_port)
            .field("smtp_use_tls", &self.smtp_use_tls)
            .field(
                "smtp_username",
                &match &self.smtp_username {
                    Some(_) => "<redacted>",
                    None => "(no-auth)",
                },
            )
            .field("smtp_password", &"<redacted>")
            .field("from_email", &self.from_email)
            .field("attachment_roots", &self.attachment_roots)
            .finish()
    }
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
        let smtp_use_tls = env.boolean("EMAIL_USE_TLS", true)?;
        if !smtp_use_tls {
            if !env.boolean("PILOTWAVE_ALLOW_PLAINTEXT_SMTP", false)? {
                return Err("EMAIL_USE_TLS=false sends SMTP credentials in cleartext; set PILOTWAVE_ALLOW_PLAINTEXT_SMTP=true to acknowledge (dev-only, never in production)"
                    .into());
            }
            pilotwave::logging::warn(
                "pilotwave-email: EMAIL_USE_TLS=false with PILOTWAVE_ALLOW_PLAINTEXT_SMTP=true; SMTP credentials travel in cleartext (dev-only, never in production).",
            );
        }
        let smtp_username = env
            .get("EMAIL_HOST_USER")
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        let smtp_password = env
            .get("EMAIL_HOST_PASSWORD")
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        match (&smtp_username, &smtp_password) {
            (Some(_), Some(_)) => {}
            (Some(_), None) | (None, Some(_)) => {
                return Err(
                    "EMAIL_HOST_USER and EMAIL_HOST_PASSWORD must both be set or both be absent (got only one)"
                        .into(),
                );
            }
            (None, None) => {
                if !smtp_host_is_loopback(&smtp_host) {
                    return Err(
                        "SMTP without credentials is only allowed against a loopback host (localhost/127.*/::1) with EMAIL_USE_TLS=false, PILOTWAVE_ALLOW_PLAINTEXT_SMTP=true and PILOTWAVE_ALLOW_ANONYMOUS_SMTP=true"
                            .into(),
                    );
                }
                if smtp_use_tls {
                    return Err(
                        "SMTP without credentials requires EMAIL_USE_TLS=false with PILOTWAVE_ALLOW_PLAINTEXT_SMTP=true and PILOTWAVE_ALLOW_ANONYMOUS_SMTP=true (dev/loopback only)"
                            .into(),
                    );
                }
                if !env.boolean("PILOTWAVE_ALLOW_ANONYMOUS_SMTP", false)? {
                    return Err("SMTP without credentials requires PILOTWAVE_ALLOW_ANONYMOUS_SMTP=true (dev/loopback only, with EMAIL_USE_TLS=false and PILOTWAVE_ALLOW_PLAINTEXT_SMTP=true)"
                        .into());
                }
                pilotwave::logging::warn(&format!(
                    "pilotwave-email: SMTP without AUTH against {smtp_host} (PILOTWAVE_ALLOW_ANONYMOUS_SMTP=true, dev/loopback only)."
                ));
            }
        }
        let from_email = env.required("DEFAULT_FROM_EMAIL")?;
        if !validate_mailbox(&from_email) {
            return Err(format!(
                "DEFAULT_FROM_EMAIL must parse as a mailbox, got: {from_email}"
            ));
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
        for root in &attachment_roots {
            pilotwave::config::validate_root(root)
                .map_err(|e| format!("PILOTWAVE_ATTACHMENT_ROOTS: {e}"))?;
        }

        Ok(Self {
            smtp_host,
            smtp_port,
            smtp_use_tls,
            smtp_username,
            smtp_password,
            from_email,
            attachment_roots,
        })
    }
}

fn validate_mailbox(value: &str) -> bool {
    let addr = match (value.find('<'), value.rfind('>')) {
        (Some(start), Some(end)) if start < end => &value[start + 1..end],
        _ => value,
    };
    let mut parts = addr.split('@');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(local), Some(domain), None)
            if !local.is_empty()
                && !domain.is_empty()
                && !local.chars().any(char::is_whitespace)
                && !domain.chars().any(char::is_whitespace)
    )
}

fn smtp_host_is_loopback(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    let bare = lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower);
    if bare == "localhost" || bare == "::1" {
        return true;
    }
    bare.strip_prefix("127.").is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilotwave::config::Env;

    fn base_vars() -> Vec<(&'static str, &'static str)> {
        vec![
            ("EMAIL_HOST", "smtp.example.com"),
            ("EMAIL_HOST_USER", "user"),
            ("EMAIL_HOST_PASSWORD", "secret"),
            ("DEFAULT_FROM_EMAIL", "CRM <crm@example.com>"),
        ]
    }

    fn test_env(extra: &[(&str, &str)]) -> Env {
        let values = base_vars()
            .into_iter()
            .chain(extra.iter().copied())
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Env {
            values,
            read_process_env: false,
        }
    }

    fn config_with(extra: &[(&str, &str)]) -> Result<EmailConfig, String> {
        EmailConfig::from_env(&test_env(extra))
    }

    fn config_sin_auth(extra: &[(&str, &str)]) -> Result<EmailConfig, String> {
        let mut values: Vec<(String, String)> = base_vars()
            .into_iter()
            .filter(|(k, _)| *k != "EMAIL_HOST_USER" && *k != "EMAIL_HOST_PASSWORD")
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        values.extend(
            extra
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        EmailConfig::from_env(&Env {
            values,
            read_process_env: false,
        })
    }

    fn loopback_sin_auth(extra: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = vec![
            ("EMAIL_HOST", "localhost"),
            ("EMAIL_USE_TLS", "false"),
            ("PILOTWAVE_ALLOW_PLAINTEXT_SMTP", "true"),
            ("PILOTWAVE_ALLOW_ANONYMOUS_SMTP", "true"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        out.extend(
            extra
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        out
    }

    #[test]
    fn defaults_smtp_timeout_from_y_sin_roots() {
        let cfg = config_with(&[]).unwrap();
        assert_eq!(cfg.smtp_port, 587);
        assert!(cfg.smtp_use_tls);
        assert_eq!(cfg.smtp_host, "smtp.example.com");
        assert!(cfg.attachment_roots.is_empty());
    }

    #[test]
    fn debug_redacts_secrets() {
        let shown = format!("{:?}", config_with(&[]).unwrap());
        assert!(!shown.contains("secret"));
        assert!(shown.contains("smtp.example.com"));
    }

    #[test]
    fn debug_sin_auth_no_filtra_y_marca() {
        let shown = format!("{:?}", config_with(&[]).unwrap());
        assert!(!shown.contains("secret"));
        assert!(!shown.contains("\"user\""));

        let mut values: Vec<(String, String)> = base_vars()
            .into_iter()
            .filter(|(k, _)| *k != "EMAIL_HOST_USER" && *k != "EMAIL_HOST_PASSWORD")
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        values.extend(loopback_sin_auth(&[]));
        let shown = format!(
            "{:?}",
            EmailConfig::from_env(&Env {
                values,
                read_process_env: false
            })
            .unwrap()
        );
        assert!(shown.contains("(no-auth)"));
        assert!(!shown.contains("secret"));
    }

    #[test]
    fn attachment_roots_sin_fallback_y_relativas_fallan() {
        assert!(config_with(&[]).unwrap().attachment_roots.is_empty());
        assert!(
            config_with(&[("MEDIA_ROOT", "/srv/media")])
                .unwrap()
                .attachment_roots
                .is_empty()
        );
        let a = std::env::temp_dir().join("pw-att-a");
        let b = std::env::temp_dir().join("pw-att-b");
        let raw = format!("{}, {} ,", a.display(), b.display());
        let cfg = config_with(&[("PILOTWAVE_ATTACHMENT_ROOTS", raw.as_str())]).unwrap();
        assert_eq!(cfg.attachment_roots, vec![a, b]);
        assert!(config_with(&[("PILOTWAVE_ATTACHMENT_ROOTS", "media/x")]).is_err());
    }

    #[test]
    fn smtp_sin_tls_exige_opt_in_explicito() {
        assert!(config_with(&[("EMAIL_USE_TLS", "false")]).is_err());
        let cfg = config_with(&[
            ("EMAIL_USE_TLS", "false"),
            ("PILOTWAVE_ALLOW_PLAINTEXT_SMTP", "true"),
        ])
        .unwrap();
        assert!(!cfg.smtp_use_tls);
        assert!(config_with(&[]).unwrap().smtp_use_tls);
    }

    #[test]
    fn smtp_con_auth_ok_y_sin_auth_loopback_ok() {
        let cfg = config_with(&[]).unwrap();
        assert_eq!(cfg.smtp_username.as_deref(), Some("user"));
        assert_eq!(cfg.smtp_password.as_deref(), Some("secret"));

        let mut values: Vec<(String, String)> = base_vars()
            .into_iter()
            .filter(|(k, _)| *k != "EMAIL_HOST_USER" && *k != "EMAIL_HOST_PASSWORD")
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        values.extend(loopback_sin_auth(&[]));
        let cfg = EmailConfig::from_env(&Env {
            values,
            read_process_env: false,
        })
        .unwrap();
        assert_eq!(cfg.smtp_username, None);
        assert_eq!(cfg.smtp_password, None);
    }

    #[test]
    fn smtp_solo_uno_falla_alto() {
        assert!(config_sin_auth(&[("EMAIL_HOST_USER", "solo-uno")]).is_err());
        assert!(config_sin_auth(&[("EMAIL_HOST_PASSWORD", "solo-una")]).is_err());

        let mut values: Vec<(String, String)> = base_vars()
            .into_iter()
            .filter(|(k, _)| *k != "EMAIL_HOST_PASSWORD")
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        values.extend(loopback_sin_auth(&[]));
        assert!(
            EmailConfig::from_env(&Env {
                values,
                read_process_env: false
            })
            .is_err()
        );
    }

    #[test]
    fn smtp_sin_auth_remoto_o_con_tls_falla() {
        assert!(
            config_sin_auth(&[
                ("EMAIL_HOST", "smtp.example.com"),
                ("EMAIL_USE_TLS", "false"),
                ("PILOTWAVE_ALLOW_PLAINTEXT_SMTP", "true"),
                ("PILOTWAVE_ALLOW_ANONYMOUS_SMTP", "true"),
            ])
            .is_err()
        );
        assert!(
            config_sin_auth(&[
                ("EMAIL_HOST", "localhost"),
                ("PILOTWAVE_ALLOW_ANONYMOUS_SMTP", "true"),
            ])
            .is_err()
        );
        assert!(
            config_sin_auth(&[
                ("EMAIL_HOST", "localhost"),
                ("EMAIL_USE_TLS", "false"),
                ("PILOTWAVE_ALLOW_PLAINTEXT_SMTP", "true"),
            ])
            .is_err()
        );
        assert!(
            config_sin_auth(&[
                ("EMAIL_HOST", "localhost"),
                ("EMAIL_USE_TLS", "false"),
                ("PILOTWAVE_ALLOW_ANONYMOUS_SMTP", "true"),
            ])
            .is_err()
        );
    }

    #[test]
    fn smtp_credenciales_en_blanco_equivalen_a_ausentes() {
        let mut values: Vec<(String, String)> = base_vars()
            .into_iter()
            .filter(|(k, _)| *k != "EMAIL_HOST_USER" && *k != "EMAIL_HOST_PASSWORD")
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        values.extend(loopback_sin_auth(&[
            ("EMAIL_HOST_USER", " "),
            ("EMAIL_HOST_PASSWORD", "\t "),
        ]));
        let cfg = EmailConfig::from_env(&Env {
            values,
            read_process_env: false,
        })
        .unwrap();
        assert_eq!(cfg.smtp_username, None);

        assert!(
            config_sin_auth(&[("EMAIL_HOST_USER", " "), ("EMAIL_HOST_PASSWORD", "secreta"),])
                .is_err()
        );
    }

    #[test]
    fn smtp_host_loopback_acepta_variantes() {
        assert!(smtp_host_is_loopback("localhost"));
        assert!(smtp_host_is_loopback("LOCALHOST"));
        assert!(smtp_host_is_loopback(" localhost "));
        assert!(smtp_host_is_loopback("127.0.0.1"));
        assert!(smtp_host_is_loopback("127.1.2.3"));
        assert!(smtp_host_is_loopback("::1"));
        assert!(smtp_host_is_loopback("[::1]"));
        assert!(smtp_host_is_loopback("[127.0.0.1]"));
        assert!(!smtp_host_is_loopback("smtp.example.com"));
        assert!(!smtp_host_is_loopback("127.0.0.1.evil.com"));
        assert!(!smtp_host_is_loopback(""));
        assert!(!smtp_host_is_loopback("localhost:1025"));
        assert!(!smtp_host_is_loopback("smtp://localhost"));
        assert!(!smtp_host_is_loopback("localhost."));
        assert!(!smtp_host_is_loopback("127."));
        assert!(!smtp_host_is_loopback("127.a"));
        assert!(!smtp_host_is_loopback("0.0.0.0"));
    }

    #[test]
    fn smtp_sin_auth_borde_bandera_y_puerto() {
        assert!(
            config_sin_auth(&[
                ("EMAIL_HOST", "localhost"),
                ("EMAIL_USE_TLS", "false"),
                ("PILOTWAVE_ALLOW_PLAINTEXT_SMTP", "true"),
                ("PILOTWAVE_ALLOW_ANONYMOUS_SMTP", "quizas"),
            ])
            .is_err()
        );
        assert!(
            config_sin_auth(&[
                ("EMAIL_HOST", "localhost"),
                ("EMAIL_PORT", " 1025 "),
                ("EMAIL_USE_TLS", "false"),
                ("PILOTWAVE_ALLOW_PLAINTEXT_SMTP", "true"),
                ("PILOTWAVE_ALLOW_ANONYMOUS_SMTP", "true"),
            ])
            .is_err()
        );
        let mut values: Vec<(String, String)> = base_vars()
            .into_iter()
            .filter(|(k, _)| *k != "EMAIL_HOST_USER" && *k != "EMAIL_HOST_PASSWORD")
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        values.extend(loopback_sin_auth(&[("EMAIL_HOST", " localhost ")]));
        let cfg = EmailConfig::from_env(&Env {
            values,
            read_process_env: false,
        })
        .unwrap();
        assert_eq!(cfg.smtp_host, "localhost");

        assert!(config_sin_auth(&[("EMAIL_HOST", " ")]).is_err());
    }
}
