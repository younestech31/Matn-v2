fn main() {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
    println!("cargo:rustc-env=WORDCRAFT_BUILT_VERSION={version}");
    println!("cargo:rustc-check-cfg=cfg(wordcraft_nightly_v1)");
    println!("cargo:rerun-if-changed=../../vendor/wordcraft/assets/app-icon/wordcraft.ico");
    println!("cargo:rerun-if-env-changed=WORDCRAFT_REQUIRE_WINRES");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../vendor/wordcraft/assets/app-icon/wordcraft.ico")
        .set("ProductName", "مَتْن")
        .set("FileDescription", "مَتْن — محرّر العقود والتوثيق")
        .set("CompanyName", "Matn Project")
        .set("LegalCopyright", "WordCraft authors: MIT OR Apache-2.0")
        .set("OriginalFilename", "matn.exe")
        .set("InternalName", "matn")
        .set("ProductVersion", &version)
        .set("FileVersion", &version);

    if let Err(error) = resource.compile() {
        if std::env::var_os("WORDCRAFT_REQUIRE_WINRES").is_some() {
            eprintln!("embedding Matn Windows resources failed: {error}");
            std::process::exit(1);
        }
        println!("cargo:warning=matn.exe built without icon/version resources: {error}");
    }
}
