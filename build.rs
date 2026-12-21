//! Embeds the Windows application icon. No secrets are baked in: the feedback endpoint is read at
//! run time on the user's PC (see src/feedback.rs).

fn main() {
    println!("cargo:rerun-if-changed=assets/brand/app.rc");
    println!("cargo:rerun-if-changed=assets/brand/lockin.ico");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let resource = out.join("lockin-icon.res");
        let status = std::process::Command::new("rc.exe").args(["/nologo", "/i", "assets/brand", "/fo"]).arg(&resource).arg("assets/brand/app.rc").status().expect("run Windows SDK rc.exe");
        assert!(status.success(), "icon compilation failed");
        println!("cargo:rustc-link-arg={}", resource.display());
    } else if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let resource = out.join("lockin-icon.o");
        let status = std::process::Command::new("windres")
            .args([
                "--input",
                "assets/brand/app.rc",
                "--output-format=coff",
                "--include-dir",
                "assets/brand",
                "--output",
            ])
            .arg(&resource)
            .status()
            .expect("run windres to compile the LockIn icon resource");
        assert!(
            status.success(),
            "windres failed to compile assets/brand/app.rc"
        );
        println!("cargo:rustc-link-arg={}", resource.display());
    }
}
