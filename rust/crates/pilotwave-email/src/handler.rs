//! Email task handler (ported).

use crate::config::EmailConfig;
use pilotwave::ClaimedTask;
use pilotwave::config::DbConfig;
use pilotwave::contract;
use pilotwave::task::{TaskContext, TaskError, TaskHandler, TaskOutcome, WorkerSpec};

use crate::attachments;
use crate::mailer;

pub const TASK_EMAIL: &str = "pilotwave.tasks.email";

/// Failure codes (kept for compatibility with skeleton).
pub const FAILURE_UNKNOWN_TASK: &str = "pilotwave_worker.unknown_task";
pub const FAILURE_SCHEMA: &str = "pilotwave_worker.schema_error";

/// Email handler holding DB + email configuration.
pub struct EmailHandler {
    pub db: DbConfig,
    pub email: EmailConfig,
}

impl EmailHandler {
    pub fn new(db: DbConfig, email: EmailConfig) -> Self {
        Self { db, email }
    }
}

impl WorkerSpec for EmailHandler {
    const QUEUE: &'static str = contract::QUEUE_EMAIL;
    const TASK_PATHS: &'static [&'static str] = &[TASK_EMAIL];
    const HEARTBEAT_NAMESPACE: &'static str = "pilotwave.email";
}

impl TaskHandler for EmailHandler {
    async fn handle(
        &self,
        task: &ClaimedTask,
        _ctx: &TaskContext<'_>,
    ) -> Result<TaskOutcome, TaskError> {
        if task.task_path != TASK_EMAIL {
            return Err(TaskError::permanent(
                FAILURE_UNKNOWN_TASK,
                format!("unsupported task_path: {}", task.task_path),
            ));
        }

        let parsed = match pilotwave::Task::parse(task.task_path.as_str(), &task.args_kwargs) {
            Ok(t) => t,
            Err(err) => {
                return Err(TaskError::Permanent {
                    code: err.code,
                    detail: err.detail,
                });
            }
        };

        let kwargs = match parsed {
            pilotwave::Task::Email(k) => k,
            _ => {
                return Err(TaskError::permanent(
                    "pilotwave_worker.unknown_task",
                    format!("unsupported task: {:?}", task.task_path),
                ));
            }
        };

        // Map generated kwargs into existing EmailContent.
        if kwargs.recipient_list.is_empty() {
            return Err(TaskError::Permanent {
                code: "pilotwave_worker.schema_error",
                detail: "recipient_list must not be empty".to_owned(),
            });
        }
        if kwargs.recipient_list.len() > 100 {
            return Err(TaskError::Permanent {
                code: "pilotwave_worker.schema_error",
                detail: "recipient_list too long".to_owned(),
            });
        }
        for (index, recipient) in kwargs.recipient_list.iter().enumerate() {
            if !contract::is_valid_to(recipient) {
                return Err(TaskError::Permanent {
                    code: contract::FAILURE_HEADER,
                    detail: format!("invalid recipient_list[{index}]: {recipient:?}"),
                });
            }
        }
        if !contract::is_valid_to(&kwargs.from_email) {
            return Err(TaskError::Permanent {
                code: contract::FAILURE_HEADER,
                detail: format!("invalid from_email: {:?}", kwargs.from_email),
            });
        }
        if !contract::is_valid_subject(&kwargs.subject) {
            return Err(TaskError::Permanent {
                code: contract::FAILURE_HEADER,
                detail: "invalid subject".to_owned(),
            });
        }
        if kwargs.message.len() > contract::MAX_BODY_BYTES {
            return Err(TaskError::Permanent {
                code: "pilotwave_worker.schema_error",
                detail: "body too large".to_owned(),
            });
        }
        if let Some(html) = &kwargs.html_message
            && html.len() > contract::MAX_BODY_BYTES
        {
            return Err(TaskError::Permanent {
                code: "pilotwave_worker.schema_error",
                detail: "body too large".to_owned(),
            });
        }
        let paths = kwargs.attachment_paths.clone().unwrap_or_default();
        let sizes: Vec<i64> = kwargs.attachment_sizes.clone().unwrap_or_default();
        if paths.len() != sizes.len() {
            return Err(TaskError::Permanent {
                code: "pilotwave_worker.schema_error",
                detail: "attachment paths/sizes must be paired".to_owned(),
            });
        }
        if paths.len() > contract::MAX_ATTACHMENTS {
            return Err(TaskError::Permanent {
                code: "pilotwave_worker.path_policy_violation",
                detail: "too many attachments".to_owned(),
            });
        }
        let mut total = 0_u64;
        for (index, (path, size)) in paths.iter().zip(&sizes).enumerate() {
            if path.is_empty() || path.contains(['\r', '\n', '\0']) {
                return Err(TaskError::Permanent {
                    code: "pilotwave_worker.schema_error",
                    detail: format!("invalid path at {index}"),
                });
            }
            if *size < 0 {
                return Err(TaskError::Permanent {
                    code: "pilotwave_worker.schema_error",
                    detail: format!("invalid size at {index}"),
                });
            }
            let sz = *size as u64;
            if sz > contract::MAX_FILE_BYTES {
                return Err(TaskError::Permanent {
                    code: "pilotwave_worker.path_policy_violation",
                    detail: "file exceeds per-file cap".to_owned(),
                });
            }
            total = total.saturating_add(sz);
            if total > contract::MAX_TOTAL_BYTES {
                return Err(TaskError::Permanent {
                    code: "pilotwave_worker.path_policy_violation",
                    detail: "attachments exceed total cap".to_owned(),
                });
            }
        }
        let content = contract::EmailContent {
            to: kwargs.recipient_list.clone(),
            from_email: Some(kwargs.from_email.clone()),
            subject: kwargs.subject.clone(),
            text_body: Some(kwargs.message.clone()),
            html_body: kwargs.html_message.clone(),
            attachment_paths: paths,
            attachment_sizes: sizes.into_iter().map(|x| x as u64).collect(),
        };

        let attachments =
            match attachments::load(&self.email.attachment_roots, &content.attachment_paths) {
                Ok(files) => files,
                Err(err) => {
                    return Err(TaskError::Permanent {
                        code: err.code(),
                        detail: err.detail().to_owned(),
                    });
                }
            };

        match mailer::send(&self.db, &self.email, &content, &attachments).await {
            Ok(()) => Ok(TaskOutcome::Success),
            Err(mailer::SendError::Transient(detail)) => Err(TaskError::Transient {
                code: "pilotwave_worker.smtp_transient",
                exhausted_code: contract::FAILURE_SMTP_EXHAUSTED,
                detail,
            }),
            Err(mailer::SendError::Permanent(detail)) => Err(TaskError::Permanent {
                code: contract::FAILURE_SMTP_PERMANENT,
                detail,
            }),
            Err(mailer::SendError::Header(detail)) => Err(TaskError::Permanent {
                code: contract::FAILURE_HEADER,
                detail,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EmailConfig;
    use pilotwave::ClaimedTask;
    use pilotwave::config::{DbConfig, Env};
    use pilotwave::task::TaskContext;

    fn test_config() -> (DbConfig, EmailConfig) {
        let values = vec![
            ("PILOTWAVE_DATABASE_URL", "postgres://u:p@127.0.0.1/db"),
            ("PILOTWAVE_TASK_PATHS", "pilotwave.tasks.mail_notification"),
            ("EMAIL_HOST", "smtp.example.com"),
            ("EMAIL_HOST_USER", "user"),
            ("EMAIL_HOST_PASSWORD", "secret"),
            ("DEFAULT_FROM_EMAIL", "CRM <crm@example.com>"),
        ];
        let env = Env {
            values: values
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            read_process_env: false,
        };
        let db = DbConfig::from_env(&env).unwrap();
        let email = EmailConfig::from_env(&env).unwrap();
        (db, email)
    }

    #[tokio::test]
    async fn unknown_task_path_is_permanent() {
        let handler = {
            let (db, email) = test_config();
            EmailHandler::new(db, email)
        };
        let task = ClaimedTask {
            id: "00000000-0000-0000-0000-000000000000".to_owned(),
            args_kwargs: "{}".to_owned(),
            attempts: 1,
            task_path: "nope".to_owned(),
        };
        let ctx = TaskContext {
            scope: &pilotwave::QueueScope::new(
                "pilotwave.email".to_owned(),
                "default".to_owned(),
                vec![],
            ),
            attempt: 0,
        };
        let err = handler.handle(&task, &ctx).await.unwrap_err();
        match err {
            TaskError::Permanent { code, .. } => assert_eq!(code, FAILURE_UNKNOWN_TASK),
            _ => panic!("expected permanent"),
        }
    }

    #[tokio::test]
    async fn malformed_payload_is_permanent_schema_or_header() {
        let handler = {
            let (db, email) = test_config();
            EmailHandler::new(db, email)
        };
        let task = ClaimedTask {
            id: "00000000-0000-0000-0000-000000000000".to_owned(),
            args_kwargs: "not json".to_owned(),
            attempts: 1,
            task_path: TASK_EMAIL.to_owned(),
        };
        let ctx = TaskContext {
            scope: &pilotwave::QueueScope::new(
                "pilotwave.email".to_owned(),
                "default".to_owned(),
                vec![],
            ),
            attempt: 0,
        };
        let err = handler.handle(&task, &ctx).await.unwrap_err();
        match err {
            TaskError::Permanent { code, .. } => {
                assert!(code.contains("schema_error") || code.contains("header_violation"))
            }
            _ => panic!("expected permanent"),
        }
    }
}
