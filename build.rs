use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=ui/theme.slint");
    println!("cargo:rerun-if-changed=ui/main.slint");
    println!("cargo:rerun-if-changed=ui/components");
    println!("cargo:rerun-if-changed=ui/modals");
    println!("cargo:rerun-if-changed=assets/logo.png");
    println!("cargo:rerun-if-changed=assets/jelly-reader.ico");

    let ui_entry = Path::new("ui/main.slint");
    if !ui_entry.exists() {
        panic!("Missing Slint entry point at {}", ui_entry.display());
    }

    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into());

    slint_build::compile_with_config(ui_entry, config)
        .expect("Failed to compile Slint UI sources");

    #[cfg(target_os = "windows")]
    embed_windows_resources();
}

#[cfg(target_os = "windows")]
fn embed_windows_resources() {
    let mut res = winresource::WindowsResource::new();
    let ico_path = Path::new("assets/jelly-reader.ico");
    if ico_path.exists() {
        res.set_icon("assets/jelly-reader.ico");
    }
    res.set("ProductName", "Jelly Reader");
    res.set("FileDescription", "Jelly Reader - Desktop PDF Reader");
    res.set("CompanyName", "Jelly Reader");
    res.set("LegalCopyright", "Copyright (c) 2026 Jelly Reader");
    res.set("FileVersion", "1.0.0.0");
    res.set("ProductVersion", "1.0.0");
    if let Err(err) = res.compile() {
        println!("cargo:warning=Could not embed Windows resource metadata: {err}");
    }
}
