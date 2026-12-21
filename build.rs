use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/wooble.rc");
    println!("cargo:rerun-if-changed=assets/wooble.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
        || std::env::var("PROFILE").as_deref() != Ok("release")
        || std::env::var_os("CARGO_FEATURE_SERVO_BACKEND").is_none()
    {
        return;
    }
    let output = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"))
        .join("wooble.res");
    let status = Command::new("rc.exe")
        .args(["/nologo", "/fo"])
        .arg(&output)
        .arg("assets/wooble.rc")
        .status()
        .expect("run rc.exe from the Visual Studio Developer Command Prompt");
    assert!(
        status.success(),
        "Windows application icon compilation failed"
    );
    println!("cargo:rustc-link-arg-bin=wooble={}", output.display());
}
