//! Email task handler (ported).

use pilotwave::ClaimedTask;
use pilotwave::config::Config;
use pilotwave::contract;
use pilotwave::task::{TaskContext, TaskError, TaskHandler, TaskOutcome, WorkerSpec};

use crate::attachments;
use crate::mailer;

pub const TASK_EMAIL: &str = "pilotwave.tasks.email";
pub const TASK_MAIL_NOTIFICATION: &str = contract::TASK_MAIL_NOTIFICATION;

/// Failure codes (kept for compatibility with skeleton).
pub const FAILURE_UNKNOWN_TASK: &str = "pilotwave_email.unknown_task";
pub const FAILURE_SCHEMA: &str = "pilotwave_email.schema_error";

/// Email handler holding the shared Config.
pub struct EmailHandler {
    pub config: Config,
}

impl EmailHandler {
    pub fn new(config: Config) -> Self {
        Self { config }
    }
}

impl WorkerSpec for EmailHandler {
    const QUEUE: &'static str = contract::QUEUE_EMAIL;
    const TASK_PATHS: &'static [&'static str] = &[TASK_EMAIL, TASK_MAIL_NOTIFICATION];
    const HEARTBEAT_NAMESPACE: &'static str = "pilotwave_worker";
}

impl TaskHandler for EmailHandler {
    async fn handle(
        &self,
        task: &ClaimedTask,
        _ctx: &TaskContext<'_>,
    ) -> Result<TaskOutcome, TaskError> {
        if task.task_path != TASK_EMAIL && task.task_path != TASK_MAIL_NOTIFICATION {
            return Err(TaskError::permanent(
                FAILURE_UNKNOWN_TASK,
                format!("unsupported task_path: {}", task.task_path),
            ));
        }

        let content = match contract::parse_args_kwargs(&task.args_kwargs) {
            Ok(c) => c,
            Err(err) => {
                return Err(TaskError::Permanent {
                    code: err.code,
                    detail: err.detail,
                });
            }
        };

        let attachments =
            match attachments::load(&self.config.attachment_roots, &content.attachment_paths) {
                Ok(files) => files,
                Err(err) => {
                    return Err(TaskError::Permanent {
                        code: err.code(),
                        detail: err.detail().to_owned(),
                    });
                }
            };

        match mailer::send(&self.config, &content, &attachments).await {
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
    use pilotwave::ClaimedTask;
    use pilotwave::config::{Config, Env};
    use pilotwave::task::TaskContext;

    fn test_config() -> Config {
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
        Config::from_env(&env).unwrap()
    }

    #[tokio::test]
    async fn unknown_task_path_is_permanent() {
        let handler = EmailHandler::new(test_config());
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
        };
        let err = handler.handle(&task, &ctx).await.unwrap_err();
        match err {
            TaskError::Permanent { code, .. } => assert_eq!(code, FAILURE_UNKNOWN_TASK),
            _ => panic!("expected permanent"),
        }
    }

    #[tokio::test]
    async fn malformed_payload_is_permanent_schema_or_header() {
        let handler = EmailHandler::new(test_config());
        let task = ClaimedTask {
            id: "00000000-0000-0000-0000-000000000000".to_owned(),
            args_kwargs: "not json".to_owned(),
            attempts: 1,
            task_path: TASK_MAIL_NOTIFICATION.to_owned(),
        };
        let ctx = TaskContext {
            scope: &pilotwave::QueueScope::new(
                "pilotwave.email".to_owned(),
                "default".to_owned(),
                vec![],
            ),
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
