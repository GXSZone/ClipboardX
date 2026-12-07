fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/brand/clipboardx.ico");

    #[cfg(target_os = "windows")]
    windows_icon::embed();
}

#[cfg(target_os = "windows")]
mod windows_icon {
    use std::env;
    use std::path::PathBuf;

    pub fn embed() {
        let Some(manifest_dir) = env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from) else {
            return;
        };
        let brand_ico = manifest_dir
            .join("..")
            .join("..")
            .join("assets")
            .join("brand")
            .join("clipboardx.ico");
        if !brand_ico.exists() {
            return;
        }

        let mut res = winresource::WindowsResource::new();
        res.set_icon(brand_ico.to_string_lossy().as_ref());
        res.set("ProductName", "ClipboardX");
        res.set("FileDescription", "ClipboardX");
        res.set("LegalCopyright", "Copyright (c) ClipboardX Contributors");
        let _ = res.compile();
    }
}
