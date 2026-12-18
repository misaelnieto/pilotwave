use pilotwave::config::Env;
use pilotwave::{DoctorCheck, print_doctor_error, print_doctor_report};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

pub fn run(env: &Env) -> Result<(), pilotwave::CoreError> {
    let cfg = match crate::config::HtmlConfig::from_env(env) {
        Ok(cfg) => cfg,
        Err(err) => {
            print_doctor_error(&err);
            return Err(err);
        }
    };

    let mut checks = vec![DoctorCheck::ok("configuration", "loaded from environment")];

    // Obscura binary.
    if !pilotwave::fsutil::executable_exists(&cfg.obscura_bin) {
        checks.push(DoctorCheck::fail(
            "obscura binary",
            format!(
                "{} (install obscura or set PILOTWAVE_OBSCURA_BIN)",
                cfg.obscura_bin.display()
            ),
        ));
        print_doctor_report("Pilotwave HTML Doctor", &checks);
        return Err(format!(
            "obscura binary not found: {}",
            cfg.obscura_bin.display()
        ));
    }
    #[cfg(unix)]
    {
        let meta = std::fs::metadata(&cfg.obscura_bin)
            .map_err(|e| format!("cannot stat obscura binary: {e}"))?;
        if meta.permissions().mode() & 0o111 == 0 {
            checks.push(DoctorCheck::fail(
                "obscura binary",
                format!("{} (chmod +x)", cfg.obscura_bin.display()),
            ));
            print_doctor_report("Pilotwave HTML Doctor", &checks);
            return Err(format!(
                "obscura binary not executable: {}",
                cfg.obscura_bin.display()
            ));
        }
    }
    checks.push(DoctorCheck::ok(
        "obscura binary",
        cfg.obscura_bin.display().to_string(),
    ));

    // Output roots.
    if cfg.output_roots.is_empty() {
        checks.push(DoctorCheck::warn(
            "output roots",
            "set PILOTWAVE_OBSCURA_OUTPUT_ROOTS (renders fail closed)",
        ));
    } else {
        let mut all_exist = true;
        for root in &cfg.output_roots {
            if root.exists() {
                checks.push(DoctorCheck::ok("output root", root.display().to_string()));
            } else {
                all_exist = false;
                checks.push(DoctorCheck::fail(
                    "output root",
                    format!(
                        "{} (create it or fix PILOTWAVE_OBSCURA_OUTPUT_ROOTS)",
                        root.display()
                    ),
                ));
            }
        }
        if !all_exist {
            print_doctor_report("Pilotwave HTML Doctor", &checks);
            return Err("output root does not exist".into());
        }
    }

    checks.push(DoctorCheck::ok(
        "viewport max",
        format!("{}x{}", cfg.max_width, cfg.max_height),
    ));
    checks.push(DoctorCheck::ok(
        "wait / timeout",
        format!("{} ms / {} s", cfg.max_wait_ms, cfg.max_timeout_secs),
    ));

    print_doctor_report("Pilotwave HTML Doctor", &checks);
    Ok(())
}
