//! Compiles res/altsnap.rc (dialogs, app icon, finder icon/cursor, manifest,
//! version info) with the Windows SDK rc.exe and links it into the exe.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=res");
    // ole32 (Volume, settings window only) loads on first use, not at every start (C LoadOLEDLLOnce).
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:ole32.dll");
    // The updater's DLLs load at the first check.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:winhttp.dll");
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:bcrypt.dll");
    println!("cargo:rustc-link-lib=delayimp");
    // The manifest (common controls v6, PerMonitorV2, asInvoker) is required:
    // fail the build instead of shipping an exe without it.
    embed_resource::compile("res/altsnap.rc", embed_resource::NONE).manifest_required().unwrap();
}
