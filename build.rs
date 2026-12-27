fn main() {
    println!("cargo:rerun-if-changed=resources/app.rc");
    println!("cargo:rerun-if-changed=resources/wirebench.ico");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_OFFLINE");

    let rc_path = if std::env::var("CARGO_FEATURE_OFFLINE").is_ok() {
        let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR not set"));
        let rc_src = std::fs::read_to_string("resources/app.rc")
            .expect("failed to read resources/app.rc");
        let patched = rc_src
            .replace(
                "VALUE \"CompanyName\", \"deku\"",
                "VALUE \"CompanyName\", \"Local Tools\"",
            )
            .replace(
                "VALUE \"LegalCopyright\", \"Copyright (c) 2026 deku\"",
                "VALUE \"LegalCopyright\", \"MIT License\"",
            );
        let patched_rc = out_dir.join("app_offline.rc");
        std::fs::write(&patched_rc, patched).expect("failed to write patched app_offline.rc");
        std::fs::copy("resources/wirebench.ico", out_dir.join("wirebench.ico"))
            .expect("failed to copy resources/wirebench.ico to OUT_DIR");
        patched_rc
    } else {
        std::path::PathBuf::from("resources/app.rc")
    };

    embed_resource::compile(rc_path, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
