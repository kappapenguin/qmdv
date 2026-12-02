fn main() {
    // The .ico is generated from `assets/brand/icon-256.png` and contains
    // 16/24/32/48/64/128/256 px frames.
    println!("cargo:rerun-if-changed=../../assets/brand/qmdv.ico");

    #[cfg(windows)]
    embed_windows_resources();
}

#[cfg(windows)]
fn embed_windows_resources() {
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("../../assets/brand/qmdv.ico");
    resource.set("ProductName", "qmdv");
    resource.set("FileDescription", "qmdv - Quick Markdown Viewer");
    resource.set("OriginalFilename", "qmdv.exe");
    resource.set("LegalCopyright", "MIT License");
    resource.set("FileVersion", env!("CARGO_PKG_VERSION"));
    resource.set("ProductVersion", env!("CARGO_PKG_VERSION"));
    // Keep non-Windows toolchains and minimal MSVC installs working; the icon
    // is cosmetic, so a missing rc.exe should not fail the whole build.
    if let Err(error) = resource.compile() {
        println!("cargo:warning=failed to embed Windows resources: {error}");
    }
}
