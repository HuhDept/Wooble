use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/wooble.rc");
    println!("cargo:rerun-if-changed=assets/wooble.ico");
    println!("cargo:rerun-if-changed=assets/wooble.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    if std::env::var_os("CARGO_FEATURE_SERVO_BACKEND").is_some()
        && std::env::var_os("CARGO_FEATURE_MEDIA_GSTREAMER").is_some()
    {
        // Load these with the first video or sound. GIO alone reads the whole list of installed
        // programs from the registry when it is loaded.
        println!("cargo:rustc-link-arg-bin=wooble=delayimp.lib");
        for library in [
            "gio-2.0-0", "glib-2.0-0", "gobject-2.0-0", "gstapp-1.0-0", "gstaudio-1.0-0",
            "gstbase-1.0-0", "gstmse-1.0-0", "gstplay-1.0-0", "gstreamer-1.0-0", "gstsdp-1.0-0",
            "gstvideo-1.0-0", "gstwebrtc-1.0-0",
        ] {
            println!("cargo:rustc-link-arg-bin=wooble=/DELAYLOAD:{library}.dll");
        }
    }
    if std::env::var("PROFILE").as_deref() != Ok("release") {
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
