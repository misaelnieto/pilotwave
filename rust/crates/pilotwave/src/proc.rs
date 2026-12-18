//! Best-effort process metrics for the `status` daemon section.
//!
//! No CPU in v1: PID, uptime and RAM (RSS) only.
//! Unix reads `/proc`; Windows uses `GetProcessMemoryInfo` (working set)
//! and `GetProcessTimes` (creation time). Everything returns `Option`
//! (`None` = unreadable; the caller renders `n/a` and carries on with exit
//! 0). The `parse_*` functions are pure for platform-free testing.

use std::time::{SystemTime, UNIX_EPOCH};

/// Process RSS in kB.
/// Unix: `VmRSS` from `/proc/<pid>/status`.
/// `None` when unreadable or the line is missing.
#[cfg(unix)]
pub fn read_vmrss_kb(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    parse_vmrss_kb(&text)
}

/// Process RSS in kB.
/// Windows: `WorkingSetSize` from `GetProcessMemoryInfo` (the resident set
/// equivalent). `None` when the process cannot be opened or queried.
#[cfg(windows)]
pub fn read_vmrss_kb(pid: u32) -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };
    let handle = crate::win::WinHandle::new(unsafe {
        OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid)
    })?;
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: the handle is valid and `counters` is a live out-parameter of
    // the declared size.
    let ok = unsafe {
        GetProcessMemoryInfo(
            handle.raw(),
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    Some((counters.WorkingSetSize as u64) / 1024)
}

/// Pure function after reading: find `VmRSS: <n> kB`.
#[cfg(any(unix, test))]
pub(crate) fn parse_vmrss_kb(text: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            // `VmRSS:` shows up once in `/proc/<pid>/status`; when its
            // number does not parse, the file is truncated => None.
            return rest.split_whitespace().next()?.parse::<u64>().ok();
        }
    }
    None
}

/// `starttime` field (no. 22) of `/proc/<pid>/stat`, in clock ticks since
/// boot. `None` when the file is missing or truncated.
///
/// NOTE: `comm` (field 2, in parentheses) may contain spaces and
/// parentheses; hence the LAST `)` is located and counting starts there
/// (starttime = global field 22 = index 20 after `)`).
#[cfg(unix)]
pub fn read_starttime_ticks(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_starttime_ticks(&text)
}

/// Pure function after reading.
#[cfg(any(unix, test))]
pub(crate) fn parse_starttime_ticks(text: &str) -> Option<u64> {
    let after = text.rfind(')')?;
    let fields: Vec<&str> = text[after + 1..].split_whitespace().collect();
    // Fields 3..=22 after `)`: 20 tokens; starttime is the last one (index 19).
    if fields.len() < 20 {
        return None;
    }
    fields[19].parse::<u64>().ok()
}

/// Boot epoch seconds (`/proc/stat`, `btime <n>` line).
/// `None` when the file is missing or lacks the line.
#[cfg(unix)]
pub fn boot_time_secs() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    parse_boot_time(&text)
}

/// Pure function after reading.
#[cfg(any(unix, test))]
pub(crate) fn parse_boot_time(text: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("btime ") {
            return rest.split_whitespace().next()?.parse::<u64>().ok();
        }
    }
    None
}

/// Clock ticks per second (`sysconf(_SC_CLK_TCK)`); 100 on failure.
#[cfg(unix)]
pub fn clk_ticks_per_sec() -> u64 {
    // SAFETY: `sysconf` with `_SC_CLK_TCK` is a pure query, no side effects.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz <= 0 { 100 } else { hz as u64 }
}

/// Seconds since `pid` started. Saturating; `None` when any read fails
/// (best-effort => `n/a`).
///
/// Unix: `now - (btime + starttime/hz)`.
#[cfg(unix)]
pub fn uptime_secs(pid: u32) -> Option<u64> {
    let start_ticks = read_starttime_ticks(pid)?;
    let boot = boot_time_secs()?;
    let start_epoch = boot.saturating_add(start_ticks / clk_ticks_per_sec());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(now.saturating_sub(start_epoch))
}

/// Seconds between the Unix epoch (1970) and the Windows `FILETIME` epoch
/// (1601-01-01), used to compare `GetProcessTimes` with `SystemTime`.
#[cfg(windows)]
pub(crate) const UNIX_TO_FILETIME_EPOCH_SECS: u64 = 11_644_473_600;

/// `FILETIME` (100 ns units since 1601) as a `u64`.
#[cfg(windows)]
pub(crate) fn filetime_100ns(ft: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// Seconds since `pid` started: `now - creation time` from `GetProcessTimes`.
/// `None` when the process cannot be opened or queried.
#[cfg(windows)]
pub fn uptime_secs(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let handle = crate::win::WinHandle::new(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
    })?;
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: the handle is valid and every out-parameter is a live FILETIME.
    let ok = unsafe {
        GetProcessTimes(
            handle.raw(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    let created_secs = filetime_100ns(creation) / 10_000_000;
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs()
        .saturating_add(UNIX_TO_FILETIME_EPOCH_SECS);
    Some(now_secs.saturating_sub(created_secs))
}

/// `45s` / `2m5s` / `1h2m3s` (`3d1h2m3s` when it applies). No dependencies.
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rest = secs % 60;
    let mut out = String::new();
    if days > 0 {
        out.push_str(&format!("{days}d"));
    }
    if hours > 0 || days > 0 {
        out.push_str(&format!("{hours}h"));
    }
    if mins > 0 || hours > 0 || days > 0 {
        out.push_str(&format!("{mins}m"));
    }
    out.push_str(&format!("{rest}s"));
    out
}

/// `4192 kB (4.1 MB)`: exact integer + approximate decimal.
pub fn format_rss(kb: u64) -> String {
    format!("{kb} kB ({:.1} MB)", kb as f64 / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vmrss_parsea_kb_y_rechaza_ausente_o_basura() {
        assert_eq!(
            parse_vmrss_kb("Name:\trust\nVmRSS:\t    4192 kB\nThreads:\t1\n"),
            Some(4192)
        );
        assert_eq!(parse_vmrss_kb("Name:\trust\nThreads:\t1\n"), None);
        assert_eq!(parse_vmrss_kb("VmRSS:\t   no-num kB\n"), None);
        assert_eq!(parse_vmrss_kb(""), None);
    }

    #[test]
    fn starttime_cuenta_desde_el_ultimo_parentesis() {
        // Fields 3..=22 after `)`: starttime (22) = token 20 => value 2200.
        let after: Vec<String> = (3..=22).map(|n| (n * 100).to_string()).collect();
        let stat = format!("1234 (worker) {}", after.join(" "));
        assert_eq!(parse_starttime_ticks(&stat), Some(2200));
        // comm with spaces and parentheses: only the LAST `)` counts.
        let stat = format!("1234 (my app (test) v2) {}", after.join(" "));
        assert_eq!(parse_starttime_ticks(&stat), Some(2200));
        // Truncated (fewer than 20 tokens after `)`): None, no panic.
        assert_eq!(parse_starttime_ticks("1234 (x) R 1 2"), None);
        assert_eq!(parse_starttime_ticks("sin parentesis"), None);
    }

    #[test]
    fn boot_time_parsea_btime() {
        assert_eq!(
            parse_boot_time("cpu  1 2 3\nbtime 1763000000\nintr 4\n"),
            Some(1_763_000_000)
        );
        assert_eq!(parse_boot_time("cpu  1 2 3\n"), None);
    }

    #[test]
    fn format_uptime_casos() {
        assert_eq!(format_uptime(0), "0s");
        assert_eq!(format_uptime(45), "45s");
        assert_eq!(format_uptime(125), "2m5s");
        assert_eq!(format_uptime(3723), "1h2m3s");
        assert_eq!(format_uptime(90_061), "1d1h1m1s");
    }

    #[test]
    fn format_rss_muestra_kb_y_mb() {
        assert_eq!(format_rss(4192), "4192 kB (4.1 MB)");
        assert_eq!(format_rss(0), "0 kB (0.0 MB)");
    }

    #[cfg(unix)]
    #[test]
    fn lecturas_del_propio_pid_funcionan() {
        let pid = std::process::id();
        assert!(read_vmrss_kb(pid).is_some());
        assert!(read_starttime_ticks(pid).is_some());
        assert!(boot_time_secs().is_some());
        assert!(clk_ticks_per_sec() > 0);
        // Just started in the test: small but defined uptime.
        assert!(uptime_secs(pid).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn lecturas_del_propio_pid_funcionan() {
        let pid = std::process::id();
        assert!(read_vmrss_kb(pid).is_some());
        assert!(uptime_secs(pid).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn filetime_se_compone_de_alto_y_bajo() {
        use windows_sys::Win32::Foundation::FILETIME;
        assert_eq!(
            filetime_100ns(FILETIME {
                dwLowDateTime: 1,
                dwHighDateTime: 0
            }),
            1
        );
        assert_eq!(
            filetime_100ns(FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 1
            }),
            1 << 32
        );
        // Epoch anchor: 1970-01-01 in FILETIME units is a whole number of
        // seconds after 1601, which is what `uptime_secs` adds.
        assert_eq!(UNIX_TO_FILETIME_EPOCH_SECS, 11_644_473_600);
    }

    #[cfg(unix)]
    #[test]
    fn pid_inexistente_da_none() {
        assert_eq!(read_vmrss_kb(u32::MAX), None);
        assert_eq!(read_starttime_ticks(u32::MAX), None);
        assert_eq!(uptime_secs(u32::MAX), None);
    }

    #[cfg(windows)]
    #[test]
    fn pid_inexistente_da_none() {
        assert_eq!(read_vmrss_kb(u32::MAX), None);
        assert_eq!(uptime_secs(u32::MAX), None);
    }
}
