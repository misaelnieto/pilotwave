//! `pilotwave-email doctor` — domain preflight checks (ADR-005 §3.1).

use pilotwave::{DoctorCheck, print_doctor_error, print_doctor_report};

pub fn run(env: &pilotwave::config::Env) -> Result<(), String> {
    let cfg = match crate::config::EmailConfig::from_env(env) {
        Ok(cfg) => cfg,
        Err(err) => {
            print_doctor_error(&err);
            return Err(err);
        }
    };

    let mut checks = vec![
        DoctorCheck::ok("configuration", "loaded from environment"),
        DoctorCheck::ok(
            "smtp endpoint",
            format!(
                "{}:{} ({})",
                cfg.smtp_host,
                cfg.smtp_port,
                smtp_auth_desc(&cfg)
            ),
        ),
        DoctorCheck::ok("sender", cfg.from_email.clone()),
    ];

    if cfg.attachment_roots.is_empty() {
        checks.push(DoctorCheck::warn(
            "attachment roots",
            "set PILOTWAVE_ATTACHMENT_ROOTS (attachment sends fail closed)",
        ));
    } else {
        let mut all_exist = true;
        for root in &cfg.attachment_roots {
            if root.exists() {
                checks.push(DoctorCheck::ok(
                    "attachment root",
                    root.display().to_string(),
                ));
            } else {
                all_exist = false;
                checks.push(DoctorCheck::fail(
                    "attachment root",
                    format!(
                        "{} (create it or fix PILOTWAVE_ATTACHMENT_ROOTS)",
                        root.display()
                    ),
                ));
            }
        }
        if !all_exist {
            print_doctor_report("Pilotwave Email Doctor", &checks);
            return Err("attachment root does not exist".to_owned());
        }
    }

    print_doctor_report("Pilotwave Email Doctor", &checks);
    Ok(())
}

fn smtp_auth_desc(cfg: &crate::config::EmailConfig) -> &'static str {
    match (&cfg.smtp_username, &cfg.smtp_password) {
        (Some(_), Some(_)) => "authenticated",
        (None, None) => "anonymous (dev only)",
        _ => "misconfigured",
    }
}
