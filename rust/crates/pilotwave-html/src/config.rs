//! Page-specific operational configuration (ADR-005 §3.4).
//!
//! Obscura is an external binary. Output roots are fail-closed, and viewport
//! dimensions, wait time, and timeout all have hard configured maxima.

use std::path::PathBuf;

/// Page worker configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlConfig {
    /// Path to the external Obscura binary (never linked into the worker).
    pub obscura_bin: PathBuf,

    /// Roots into which PNG outputs may be written (fail-closed).
    pub output_roots: Vec<PathBuf>,

    /// Hard maximum viewport width.
    pub max_width: u32,

    /// Hard maximum viewport height.
    pub max_height: u32,

    /// Hard maximum `wait_ms`.
    pub max_wait_ms: u64,

    /// Hard maximum `timeout_secs`.
    pub max_timeout_secs: u64,
}

impl HtmlConfig {
    /// Load page configuration from the shared environment.
    pub fn from_env(env: &pilotwave::config::Env) -> Result<Self, pilotwave::CoreError> {
        let obscura_bin_raw = env.optional("PILOTWAVE_OBSCURA_BIN", "obscura");
        if obscura_bin_raw.trim().is_empty() {
            return Err("PILOTWAVE_OBSCURA_BIN must not be empty".into());
        }
        let obscura_bin = PathBuf::from(obscura_bin_raw.trim());

        let output_roots: Vec<PathBuf> = match env.get("PILOTWAVE_OBSCURA_OUTPUT_ROOTS") {
            Some(raw) => raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect(),
            None => Vec::new(),
        };
        if output_roots.iter().any(|r| !r.is_absolute()) {
            return Err("PILOTWAVE_OBSCURA_OUTPUT_ROOTS must be absolute paths".into());
        }
        for root in &output_roots {
            pilotwave::config::validate_root(root)
                .map_err(|e| format!("PILOTWAVE_OBSCURA_OUTPUT_ROOTS: {e}"))?;
        }

        let max_width = env.u64("PILOTWAVE_HTML_MAX_WIDTH", 4096)? as u32;
        if max_width == 0 {
            return Err("PILOTWAVE_HTML_MAX_WIDTH must be >= 1".into());
        }
        let max_height = env.u64("PILOTWAVE_HTML_MAX_HEIGHT", 4096)? as u32;
        if max_height == 0 {
            return Err("PILOTWAVE_HTML_MAX_HEIGHT must be >= 1".into());
        }
        let max_wait_ms = env.u64("PILOTWAVE_HTML_MAX_WAIT_MS", 30_000)?;
        if max_wait_ms == 0 {
            return Err("PILOTWAVE_HTML_MAX_WAIT_MS must be >= 1".into());
        }
        let max_timeout_secs = env.u64("PILOTWAVE_HTML_MAX_TIMEOUT_SECS", 120)?;
        if max_timeout_secs == 0 {
            return Err("PILOTWAVE_HTML_MAX_TIMEOUT_SECS must be >= 1".into());
        }

        Ok(Self {
            obscura_bin,
            output_roots,
            max_width,
            max_height,
            max_wait_ms,
            max_timeout_secs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_env(extra: &[(&str, &str)]) -> pilotwave::config::Env {
        let values: Vec<(String, String)> = extra
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        pilotwave::config::Env {
            values,
            read_process_env: false,
        }
    }

    #[test]
    fn from_env_defaults() {
        let cfg = HtmlConfig::from_env(&test_env(&[])).unwrap();
        assert_eq!(cfg.obscura_bin, std::path::PathBuf::from("obscura"));
        assert!(cfg.output_roots.is_empty());
        assert_eq!(cfg.max_width, 4096);
        assert_eq!(cfg.max_height, 4096);
        assert_eq!(cfg.max_wait_ms, 30_000);
        assert_eq!(cfg.max_timeout_secs, 120);
    }

    #[test]
    fn from_env_output_roots() {
        // Platform-absolute roots: `/a` is not absolute on Windows.
        let a = std::env::temp_dir().join("pw-html-out-a");
        let b = std::env::temp_dir().join("pw-html-out-b");
        let raw = format!("{}, {}", a.display(), b.display());
        let cfg = HtmlConfig::from_env(&test_env(&[(
            "PILOTWAVE_OBSCURA_OUTPUT_ROOTS",
            raw.as_str(),
        )]))
        .unwrap();
        assert_eq!(cfg.output_roots, vec![a, b]);
    }

    #[test]
    fn from_env_relative_roots_fail() {
        assert!(
            HtmlConfig::from_env(&test_env(&[("PILOTWAVE_OBSCURA_OUTPUT_ROOTS", "rel")])).is_err()
        );
    }
}
