//! Minimal line-oriented logger.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use time::OffsetDateTime;
use time::macros::format_description;

const FORMAT: &[time::format_description::FormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");

static VERBOSE: AtomicBool = AtomicBool::new(false);
static QUIET: AtomicBool = AtomicBool::new(false);
static MUTE_WARNINGS: AtomicBool = AtomicBool::new(false);
static ONE_SHOT: AtomicBool = AtomicBool::new(false);
static WARNING_COUNT: AtomicU64 = AtomicU64::new(0);
static ERROR_COUNT: AtomicU64 = AtomicU64::new(0);

pub fn set_verbose(value: bool) {
    VERBOSE.store(value, Ordering::Relaxed);
}
pub fn set_quiet(value: bool) {
    QUIET.store(value, Ordering::Relaxed);
}
pub fn set_mute_warnings(value: bool) {
    MUTE_WARNINGS.store(value, Ordering::Relaxed);
}
pub fn set_one_shot(value: bool) {
    ONE_SHOT.store(value, Ordering::Relaxed);
}
pub fn is_one_shot() -> bool {
    ONE_SHOT.load(Ordering::Relaxed)
}
pub fn is_verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}
pub fn is_quiet() -> bool {
    QUIET.load(Ordering::Relaxed)
}
pub fn is_mute_warnings() -> bool {
    MUTE_WARNINGS.load(Ordering::Relaxed)
}
pub fn warning_count() -> u64 {
    WARNING_COUNT.load(Ordering::Relaxed)
}
pub fn error_count() -> u64 {
    ERROR_COUNT.load(Ordering::Relaxed)
}
pub fn reset_counts() {
    WARNING_COUNT.store(0, Ordering::Relaxed);
    ERROR_COUNT.store(0, Ordering::Relaxed);
}

/// Print a colored warning summary to stderr using rich_rust:
/// the number is red, the text yellow.
pub fn print_warning_summary(n: u64) {
    use rich_rust::prelude::*;
    let console = Console::builder().file(Box::new(std::io::stderr())).build();
    let markup = format!("[red]{n}[/] [yellow]warning(s) (use --verbose to see details)[/]");
    let text = rich_rust::markup::render_or_plain(&markup);
    console.print_text(&text);
}

pub fn info(message: &str) {
    if QUIET.load(Ordering::Relaxed) || !VERBOSE.load(Ordering::Relaxed) {
        return;
    }
    emit("INFO", message);
}
pub fn warn(message: &str) {
    WARNING_COUNT.fetch_add(1, Ordering::Relaxed);
    if QUIET.load(Ordering::Relaxed) {
        return;
    }
    if MUTE_WARNINGS.load(Ordering::Relaxed) && !VERBOSE.load(Ordering::Relaxed) {
        return;
    }
    emit("WARN", message);
}
pub fn error(message: &str) {
    ERROR_COUNT.fetch_add(1, Ordering::Relaxed);
    if QUIET.load(Ordering::Relaxed) {
        return;
    }
    emit("ERROR", message);
}
pub fn debug(message: &str) {
    if QUIET.load(Ordering::Relaxed) || !VERBOSE.load(Ordering::Relaxed) {
        return;
    }
    emit("DEBUG", message);
}
fn emit(level: &str, message: &str) {
    let now = OffsetDateTime::now_utc()
        .format(FORMAT)
        .unwrap_or_else(|_| String::from("-"));
    eprintln!("{now} {level} {message}");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verbose_alterna_y_debug_no_emite_sin_flag() {
        set_verbose(true);
        assert!(is_verbose());
        debug("ruidoso: solo visible con -v");
        set_verbose(false);
        assert!(!is_verbose());
        debug("silencioso: no debe emitir");
        assert!(!is_verbose());
    }
    #[test]
    fn warn_incrementa_contador() {
        reset_counts();
        set_quiet(false);
        set_mute_warnings(false);
        set_verbose(false);
        warn("w");
        assert_eq!(warning_count(), 1);
        assert_eq!(error_count(), 0);
        reset_counts();
    }
}
