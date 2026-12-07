//! Image-specific operational configuration (ADR-005 §3.3).

use std::path::PathBuf;

pub const DEFAULT_MAX_INPUT_BYTES: u64 = 25 * 1024 * 1024;
pub const DEFAULT_MAX_PIXELS: u64 = 16_000_000;
pub const DEFAULT_MAX_DIMENSION: u32 = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageConfig {
    pub read_roots: Vec<PathBuf>,
    pub write_roots: Vec<PathBuf>,
    pub max_input_bytes: u64,
    pub max_pixels: u64,
    pub max_dimension: u32,
    /// Max concurrent image tasks per process (R7). Env: PILOTWAVE_IMAGE_CONCURRENCY (default 4).
    pub concurrency: usize,
}

fn parse_roots(
    env: &pilotwave::config::Env,
    name: &str,
) -> Result<Vec<PathBuf>, pilotwave::CoreError> {
    let roots: Vec<PathBuf> = match env.get(name) {
        Some(raw) => raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        None => Vec::new(),
    };
    if roots.iter().any(|r| !r.is_absolute()) {
        return Err(format!("{name} must be absolute paths"));
    }
    for root in &roots {
        pilotwave::config::validate_root(root).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(roots)
}

impl ImageConfig {
    pub fn from_env(env: &pilotwave::config::Env) -> Result<Self, pilotwave::CoreError> {
        let read_roots = parse_roots(env, "PILOTWAVE_IMAGE_READ_ROOTS")?;
        let write_roots = parse_roots(env, "PILOTWAVE_IMAGE_WRITE_ROOTS")?;

        let max_input_bytes =
            env.u64("PILOTWAVE_IMAGE_MAX_INPUT_BYTES", DEFAULT_MAX_INPUT_BYTES)?;
        let max_pixels = env.u64("PILOTWAVE_IMAGE_MAX_PIXELS", DEFAULT_MAX_PIXELS)?;
        let max_dimension_raw = env.u64(
            "PILOTWAVE_IMAGE_MAX_DIMENSION",
            DEFAULT_MAX_DIMENSION as u64,
        )?;
        if max_dimension_raw == 0 || max_dimension_raw > u32::MAX as u64 {
            return Err("PILOTWAVE_IMAGE_MAX_DIMENSION must be a positive u32".into());
        }
        let max_dimension = max_dimension_raw as u32;

        let concurrency_raw = env.u64("PILOTWAVE_IMAGE_CONCURRENCY", 4)?;
        if concurrency_raw == 0 {
            return Err("PILOTWAVE_IMAGE_CONCURRENCY must be >= 1".into());
        }
        let concurrency = concurrency_raw as usize;

        Ok(Self {
            read_roots,
            write_roots,
            max_input_bytes,
            max_pixels,
            max_dimension,
            concurrency,
        })
    }
}
