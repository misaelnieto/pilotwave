use pilotwave::config::Env;
use pilotwave::{DoctorCheck, print_doctor_error, print_doctor_report};
use std::io::Cursor;

pub fn run(env: &Env) -> Result<(), pilotwave::CoreError> {
    let cfg = match crate::config::ImageConfig::from_env(env) {
        Ok(cfg) => cfg,
        Err(err) => {
            print_doctor_error(&err);
            return Err(err);
        }
    };

    let mut checks = vec![
        DoctorCheck::ok("configuration", "loaded from environment"),
        DoctorCheck::ok("max input bytes", cfg.max_input_bytes.to_string()),
        DoctorCheck::ok("max pixels", cfg.max_pixels.to_string()),
        DoctorCheck::ok("max dimension", cfg.max_dimension.to_string()),
    ];

    let mut all_exist = true;
    for root in cfg.read_roots.iter().chain(cfg.write_roots.iter()) {
        if root.exists() {
            checks.push(DoctorCheck::ok("image root", root.display().to_string()));
        } else {
            all_exist = false;
            checks.push(DoctorCheck::fail(
                "image root",
                format!(
                    "{} (create it or fix PILOTWAVE_IMAGE_*_ROOTS)",
                    root.display()
                ),
            ));
        }
    }
    if cfg.read_roots.is_empty() && cfg.write_roots.is_empty() {
        checks.push(DoctorCheck::warn(
            "image roots",
            "set PILOTWAVE_IMAGE_READ_ROOTS and/or PILOTWAVE_IMAGE_WRITE_ROOTS (tasks fail closed)",
        ));
    }

    // Encoder availability.
    let probe = image::DynamicImage::new_rgb8(1, 1);
    let mut encoder_ok = true;
    for format in [image::ImageFormat::Png, image::ImageFormat::Jpeg] {
        let mut buf = Cursor::new(Vec::new());
        if probe.write_to(&mut buf, format).is_err() {
            encoder_ok = false;
            checks.push(DoctorCheck::fail(
                "encoder",
                format!("{format:?} (rebuild with the required image feature)"),
            ));
        }
    }
    if encoder_ok {
        checks.push(DoctorCheck::ok("encoders", "PNG, JPEG"));
    }

    print_doctor_report("Pilotwave Image Doctor", &checks);

    if !all_exist {
        return Err("image root does not exist".into());
    }
    if !encoder_ok {
        return Err("image encoder unavailable".into());
    }
    Ok(())
}
