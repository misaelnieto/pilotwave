//! SMTP sending with `lettre` (ported from the legacy crate (src/mailer.rs)).

use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Attachment, Mailbox, MultiPart, SinglePart, header::ContentType},
    transport::smtp::authentication::Credentials,
};

use pilotwave::config::Config;
use pilotwave::contract::EmailContent;

use crate::attachments::AttachmentFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    Transient(String),
    Permanent(String),
    Header(String),
}

impl SendError {
    pub fn code(&self) -> &'static str {
        match self {
            SendError::Transient(_) => "pilotwave_worker.smtp_transient",
            SendError::Permanent(_) => "pilotwave_worker.smtp_permanent",
            SendError::Header(_) => "pilotwave_worker.header_violation",
        }
    }
    pub fn detail(&self) -> &str {
        match self {
            SendError::Transient(d) | SendError::Permanent(d) | SendError::Header(d) => d,
        }
    }
}

pub fn build_message(
    from: &Mailbox,
    content: &EmailContent,
    attachments: &[AttachmentFile],
) -> Result<Message, String> {
    let to: Mailbox = content
        .to
        .parse()
        .map_err(|err| format!("invalid to mailbox: {err}"))?;
    let builder = Message::builder()
        .from(from.clone())
        .to(to)
        .subject(&content.subject);
    if attachments.is_empty() {
        return match (&content.text_body, &content.html_body) {
            (Some(text), Some(html)) => builder.multipart(MultiPart::alternative_plain_html(
                text.clone(),
                html.clone(),
            )),
            (Some(text), None) => builder.singlepart(SinglePart::plain(text.clone())),
            (None, Some(html)) => builder.singlepart(SinglePart::html(html.clone())),
            (None, None) => {
                return Err(
                    "missing body (unreachable: contract::parse_args_kwargs rejects it)".to_owned(),
                );
            }
        }
        .map_err(|err| format!("message build failed: {err}"));
    }

    let mut mixed = match (&content.text_body, &content.html_body) {
        (Some(text), Some(html)) => MultiPart::mixed().multipart(
            MultiPart::alternative_plain_html(text.clone(), html.clone()),
        ),
        (Some(text), None) => MultiPart::mixed().singlepart(SinglePart::plain(text.clone())),
        (None, Some(html)) => MultiPart::mixed().singlepart(SinglePart::html(html.clone())),
        (None, None) => {
            return Err(
                "missing body (unreachable: contract::parse_args_kwargs rejects it)".to_owned(),
            );
        }
    };
    for att in attachments {
        let content_type = ContentType::parse("application/octet-stream")
            .map_err(|err| format!("attachment content type: {err}"))?;
        mixed = mixed.singlepart(
            Attachment::new(att.filename.clone()).body(att.bytes.clone(), content_type),
        );
    }
    builder
        .multipart(mixed)
        .map_err(|err| format!("message build failed: {err}"))
}

fn transport(config: &Config) -> Result<AsyncSmtpTransport<Tokio1Executor>, SendError> {
    let mut builder = if config.smtp_use_tls {
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&config.smtp_host)
            .map_err(|err| SendError::Transient(format!("smtp relay: {err}")))?
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.smtp_host)
    };
    builder = builder.port(config.smtp_port);
    if let (Some(user), Some(password)) = (&config.smtp_user, &config.smtp_password) {
        builder = builder.credentials(Credentials::new(user.clone(), password.clone()));
    } else if config.smtp_user.is_some() || config.smtp_password.is_some() {
        return Err(SendError::Transient("half credentials".into()));
    }
    Ok(builder.build())
}

pub async fn send(
    config: &Config,
    content: &EmailContent,
    attachments: &[AttachmentFile],
) -> Result<(), SendError> {
    let mailer = transport(config)?;
    let from: Mailbox = config
        .from_email
        .parse()
        .map_err(|err| SendError::Header(format!("invalid from mailbox: {err}")))?;
    let message = build_message(&from, content, attachments).map_err(SendError::Header)?;
    match tokio::time::timeout(config.task_timeout, mailer.send(message)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(err)) if err.is_permanent() => Err(SendError::Permanent(err.to_string())),
        Ok(Err(err)) => Err(SendError::Transient(err.to_string())),
        Err(_) => Err(SendError::Transient(format!(
            "send timeout after {}s",
            config.task_timeout.as_secs()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mailbox(s: &str) -> Mailbox {
        s.parse().unwrap()
    }

    fn content(text: Option<&str>, html: Option<&str>) -> EmailContent {
        EmailContent {
            to: "team@example.com".to_owned(),
            subject: "Hola".to_owned(),
            text_body: text.map(str::to_owned),
            html_body: html.map(str::to_owned),
            attachment_paths: Vec::new(),
            attachment_sizes: Vec::new(),
        }
    }

    #[test]
    fn bodies_text_html_y_ambos_construyen_su_multipart() {
        let text_only = build_message(
            &mailbox("CRM <crm@example.com>"),
            &content(Some("hola"), None),
            &[],
        )
        .unwrap();
        let raw = String::from_utf8(text_only.formatted()).unwrap();
        assert!(raw.contains("Content-Type: text/plain"));
        assert!(raw.contains("To: team@example.com"));
        assert!(raw.contains("Subject: Hola"));

        let html_only = build_message(
            &mailbox("CRM <crm@example.com>"),
            &content(None, Some("<p>x</p>")),
            &[],
        )
        .unwrap();
        assert!(
            String::from_utf8(html_only.formatted())
                .unwrap()
                .contains("Content-Type: text/html")
        );

        let both = build_message(
            &mailbox("CRM <crm@example.com>"),
            &content(Some("hola"), Some("<p>hola</p>")),
            &[],
        )
        .unwrap();
        assert!(
            String::from_utf8(both.formatted())
                .unwrap()
                .contains("multipart/alternative")
        );
    }

    #[test]
    fn send_error_codes_match_plan() {
        assert_eq!(
            SendError::Transient("x".into()).code(),
            "pilotwave_worker.smtp_transient"
        );
        assert_eq!(
            SendError::Permanent("x".into()).code(),
            "pilotwave_worker.smtp_permanent"
        );
        assert_eq!(
            SendError::Header("x".into()).code(),
            "pilotwave_worker.header_violation"
        );
    }
}
