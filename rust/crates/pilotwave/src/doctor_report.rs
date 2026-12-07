//! Shared rendering helpers for `*-doctor` preflight commands.
//!
//! Each wave keeps its own checks (config, roots, binaries, encoders) but
//! reuses this module for the human-facing report so the format stays
//! consistent across waves.

use rich_rust::prelude::*;
use rich_rust::renderables::table::{Cell, Row, Table};

/// Status of a single preflight check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorStatus {
    /// Check passed.
    Ok,
    /// Check passed with a caveat (e.g. optional roots unset).
    Warn,
    /// Check failed.
    Fail,
}

/// One row of a doctor report.
#[derive(Debug, Clone)]
pub struct DoctorCheck {
    /// Short check name (first column).
    pub name: &'static str,
    /// Outcome of the check.
    pub status: DoctorStatus,
    /// Human-readable detail (third column).
    pub detail: String,
}

impl DoctorCheck {
    /// Convenience constructor for a passing check.
    pub fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: DoctorStatus::Ok,
            detail: detail.into(),
        }
    }

    /// Convenience constructor for a warning check.
    pub fn warn(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: DoctorStatus::Warn,
            detail: detail.into(),
        }
    }

    /// Convenience constructor for a failing check.
    pub fn fail(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: DoctorStatus::Fail,
            detail: detail.into(),
        }
    }
}

/// Render a doctor report with a title and a list of checks.
pub fn print_doctor_report(title: &str, checks: &[DoctorCheck]) {
    let console = Console::new();
    console.print(title);
    console.print("");

    let mut table = Table::new()
        .with_column(rich_rust::renderables::table::Column::new("check").style(Style::new().bold()))
        .with_column(rich_rust::renderables::table::Column::new("status"))
        .with_column(rich_rust::renderables::table::Column::new("detail"));

    for check in checks {
        let markup = match check.status {
            DoctorStatus::Ok => "[green]✓ ok[/]",
            DoctorStatus::Warn => "[yellow]! warn[/]",
            DoctorStatus::Fail => "[red]✗ fail[/]",
        };
        table.add_row(Row::new(vec![
            Cell::new(check.name),
            Cell::from_markup(markup),
            Cell::new(check.detail.clone()),
        ]));
    }

    console.print_renderable(&table);
}

/// Render a single error line (used when config cannot be loaded).
pub fn print_doctor_error(err: &str) {
    let console = Console::new();
    let text = rich_rust::markup::render_or_plain(&format!("[bold red]✗ {err}[/]"));
    console.print_text(&text);
}
