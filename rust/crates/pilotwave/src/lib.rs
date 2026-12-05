include!(concat!(env!("OUT_DIR"), "/generated.rs"));

pub type CoreError = String;

pub mod cli;
pub mod config;
pub mod contract;
pub mod daemon;
pub mod db;
pub mod doctor_report;
pub mod heartbeat;
pub mod log;
pub mod logging;
pub mod proc;
pub mod retry;
pub mod worker;

pub use db::models::{
    ClaimedTask, Heartbeat, InspectedTask, ListQuery, ListedTask, QueueStatus, TaskStatus,
};
pub use db::scope::QueueScope;

// Generic task outcome/error and worker spec contract.
pub mod task {
    use std::future::Future;

    use crate::{ClaimedTask, QueueScope};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TaskOutcome {
        Success,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum TaskError {
        Permanent {
            code: &'static str,
            detail: String,
        },
        Transient {
            code: &'static str,
            exhausted_code: &'static str,
            detail: String,
        },
    }

    impl TaskError {
        pub fn permanent(code: &'static str, detail: impl Into<String>) -> Self {
            Self::Permanent {
                code,
                detail: detail.into(),
            }
        }
        pub fn transient(
            code: &'static str,
            exhausted_code: &'static str,
            detail: impl Into<String>,
        ) -> Self {
            Self::Transient {
                code,
                exhausted_code,
                detail: detail.into(),
            }
        }
    }

    pub trait WorkerSpec {
        const QUEUE: &'static str;
        const TASK_PATHS: &'static [&'static str];
        const HEARTBEAT_NAMESPACE: &'static str;
    }

    pub trait TaskHandler: WorkerSpec + Send + Sync {
        fn handle(
            &self,
            task: &ClaimedTask,
            ctx: &TaskContext<'_>,
        ) -> impl Future<Output = Result<TaskOutcome, TaskError>> + Send;
    }

    pub struct TaskContext<'a> {
        pub scope: &'a QueueScope,
        pub attempt: u32,
    }
}
pub use clap;
pub use doctor_report::{DoctorCheck, DoctorStatus, print_doctor_error, print_doctor_report};
pub use tokio;
