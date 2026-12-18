//! Page task handler (ADR-005 §3.1, §3.4).

use pilotwave::ClaimedTask;
use pilotwave::task::{TaskContext, TaskError, TaskHandler, TaskOutcome, WorkerSpec};

use crate::config::HtmlConfig;
use crate::obscura;
use crate::payload::HtmlTask;

/// The only task path accepted by this worker.
pub const TASK_HTML: &str = "pilotwave.tasks.html";

/// Failure code for task paths outside the worker's scope.
pub const FAILURE_UNKNOWN_TASK: &str = "pilotwave_html.unknown_task";

/// Failure code for malformed payloads.
pub const FAILURE_SCHEMA: &str = "pilotwave_html.schema_error";

/// Failure code for output policy violations.
pub const FAILURE_OUTPUT_POLICY: &str = "pilotwave_html.output_policy_violation";

/// Failure code for missing Obscura binary.
pub const FAILURE_OBSCURA_MISSING: &str = "pilotwave_html.obscura_missing";

/// Failure code for render failures.
pub const FAILURE_RENDER_FAILED: &str = "pilotwave_html.render_failed";

/// Failure code for transient render/IO errors.
pub const FAILURE_TRANSIENT: &str = "pilotwave_html.transient";

/// Failure code when attempt cap is reached.
pub const FAILURE_EXHAUSTED: &str = "pilotwave_html.exhausted";

/// Page worker implementation.
pub struct HtmlHandler {
    pub config: HtmlConfig,
}

impl HtmlHandler {
    pub fn new(config: HtmlConfig) -> Self {
        Self { config }
    }
}

impl WorkerSpec for HtmlHandler {
    const QUEUE: &'static str = "pilotwave.html";
    const TASK_PATHS: &'static [&'static str] = &[TASK_HTML];
    const HEARTBEAT_NAMESPACE: &'static str = "pilotwave.html";
}

impl TaskHandler for HtmlHandler {
    async fn handle(
        &self,
        task: &ClaimedTask,
        _ctx: &TaskContext<'_>,
    ) -> Result<TaskOutcome, TaskError> {
        if task.task_path != TASK_HTML {
            return Err(TaskError::permanent(
                FAILURE_UNKNOWN_TASK,
                format!("unsupported task_path: {}", task.task_path),
            ));
        }

        let payload = match HtmlTask::parse(&task.args_kwargs) {
            Ok(p) => p,
            Err(err) => {
                return Err(TaskError::Permanent {
                    code: err.code,
                    detail: err.detail,
                });
            }
        };

        // Enforce configured maxima.
        if payload.width > self.config.max_width {
            return Err(TaskError::Permanent {
                code: FAILURE_SCHEMA,
                detail: format!(
                    "width {} exceeds max {}",
                    payload.width, self.config.max_width
                ),
            });
        }
        if payload.height > self.config.max_height {
            return Err(TaskError::Permanent {
                code: FAILURE_SCHEMA,
                detail: format!(
                    "height {} exceeds max {}",
                    payload.height, self.config.max_height
                ),
            });
        }
        if payload.wait_ms > self.config.max_wait_ms {
            return Err(TaskError::Permanent {
                code: FAILURE_SCHEMA,
                detail: format!(
                    "wait_ms {} exceeds max {}",
                    payload.wait_ms, self.config.max_wait_ms
                ),
            });
        }
        if payload.timeout_secs > self.config.max_timeout_secs {
            return Err(TaskError::Permanent {
                code: FAILURE_SCHEMA,
                detail: format!(
                    "timeout_secs {} exceeds max {}",
                    payload.timeout_secs, self.config.max_timeout_secs
                ),
            });
        }

        // Output policy + render.
        let result = obscura::render_html(
            &self.config,
            &payload.html,
            payload.width,
            payload.height,
            payload.wait_ms,
            payload.timeout_secs,
            &payload.output_path,
            &task.id,
        )
        .await;

        match result {
            Ok(_output) => Ok(TaskOutcome::Success),
            Err(obscura::ObscuraError::MissingBinary(_)) => Err(TaskError::Permanent {
                code: FAILURE_OBSCURA_MISSING,
                detail: format!(
                    "obscura binary not found: {}",
                    self.config.obscura_bin.display()
                ),
            }),
            Err(obscura::ObscuraError::Timeout) => Err(TaskError::Transient {
                code: FAILURE_TRANSIENT,
                exhausted_code: FAILURE_EXHAUSTED,
                detail: format!("obscura timed out after {}s", payload.timeout_secs),
            }),
            Err(obscura::ObscuraError::Failed { code, detail }) => {
                if code.is_empty() || code == FAILURE_TRANSIENT {
                    Err(TaskError::Transient {
                        code: FAILURE_TRANSIENT,
                        exhausted_code: FAILURE_EXHAUSTED,
                        detail,
                    })
                } else {
                    Err(TaskError::Permanent { code, detail })
                }
            }
        }
    }
}

// Helper trait method not in core? TaskError::permanent exists? Check.
// core TaskError is enum; no helper. Use constructor above. The legacy used TaskError::permanent.
// Does core define TaskError::permanent? Let's check.

#[cfg(test)]
mod tests {
    use super::*;
    use pilotwave::task::TaskContext;

    fn rt() -> pilotwave::tokio::runtime::Runtime {
        pilotwave::tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn fake_cfg(root: &std::path::Path, bin: &std::path::Path) -> HtmlConfig {
        HtmlConfig {
            obscura_bin: bin.to_path_buf(),
            output_roots: vec![root.to_path_buf()],
            max_width: 4096,
            max_height: 4096,
            max_wait_ms: 30000,
            max_timeout_secs: 120,
        }
    }

    fn make_task(path: &str, args: &str) -> ClaimedTask {
        ClaimedTask {
            id: "task-1".to_owned(),
            args_kwargs: args.to_owned(),
            attempts: 1,
            task_path: path.to_owned(),
        }
    }

    #[test]
    fn unknown_task() {
        let h = HtmlHandler::new(HtmlConfig {
            obscura_bin: std::path::PathBuf::from("obscura"),
            output_roots: vec![],
            max_width: 1,
            max_height: 1,
            max_wait_ms: 1,
            max_timeout_secs: 1,
        });
        let task = make_task("other", "{}");
        let scope = pilotwave::QueueScope::new(String::new(), String::new(), Vec::new());
        let ctx = TaskContext {
            scope: &scope,
            attempt: 0,
        };
        let res = rt().block_on(h.handle(&task, &ctx));
        assert!(
            matches!(res, Err(TaskError::Permanent { code, .. }) if code == FAILURE_UNKNOWN_TASK)
        );
    }

    #[test]
    fn schema_error() {
        let h = HtmlHandler::new(HtmlConfig {
            obscura_bin: std::path::PathBuf::from("obscura"),
            output_roots: vec![],
            max_width: 4096,
            max_height: 4096,
            max_wait_ms: 30000,
            max_timeout_secs: 120,
        });
        let task = make_task(
            TASK_HTML,
            r#"{"args":[],"kwargs":{"output_path":"/tmp/x.png"}}"#,
        );
        let scope = pilotwave::QueueScope::new(String::new(), String::new(), Vec::new());
        let ctx = TaskContext {
            scope: &scope,
            attempt: 0,
        };
        let res = rt().block_on(h.handle(&task, &ctx));
        assert!(matches!(res, Err(TaskError::Permanent { code, .. }) if code == FAILURE_SCHEMA));
    }

    /// End-to-end render with a fake Obscura written as a POSIX shell
    /// script: Unix only (Windows needs the real Obscura build).
    #[cfg(unix)]
    #[test]
    fn render_success() {
        let root = tempfile_dir("h");
        let out_root = root.join("out");
        std::fs::create_dir_all(&out_root).unwrap();
        let bin = root.join("obscura");
        std::fs::write(&bin, "#!/bin/sh\nout=\"\"\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    --screenshot) out=\"$2\"; shift 2;;\n    *) shift;;\n  esac\ndone\nprintf '\\211PNG\\r\\n\\032\\n' > \"$out\"\nprintf 'fakepngbody' >> \"$out\"\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin, perms).unwrap();
        }
        let h = HtmlHandler::new(fake_cfg(&out_root, &bin));
        let output = out_root.join("thumb.png");
        let args = format!(
            r#"{{"args":[],"kwargs":{{"html":"<p>x</p>","output_path":"{}"}}}}"#,
            output.to_string_lossy()
        );
        let task = make_task(TASK_HTML, &args);
        let scope = pilotwave::QueueScope::new(String::new(), String::new(), Vec::new());
        let ctx = TaskContext {
            scope: &scope,
            attempt: 0,
        };
        let res = rt().block_on(h.handle(&task, &ctx));
        assert!(matches!(res, Ok(pilotwave::task::TaskOutcome::Success)));
        assert!(std::fs::read(&output).unwrap().starts_with(b"\x89PNG"));
    }

    fn tempfile_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("pw-htmlh-{}-{tag}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
