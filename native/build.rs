use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/muran.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // The shortcut points at this executable, so the icon and version block
    // must live in its PE resources rather than only in the eframe viewport.
    let icon = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("assets")
        .join("muran.ico");
    let icon = icon.to_string_lossy().replace('\\', "/");
    let version = env!("CARGO_PKG_VERSION");
    let mut parts: Vec<String> = version.split('.').map(str::to_owned).collect();
    parts.resize(4, "0".to_owned());
    let numeric_version = parts.join(",");
    let rc = format!(
        "#pragma code_page(65001)\n1 ICON \"{icon}\"\n1 VERSIONINFO\nFILEVERSION {numeric_version}\nPRODUCTVERSION {numeric_version}\nFILEFLAGSMASK 0x3fL\nFILEFLAGS 0x0L\nFILEOS 0x40004L\nFILETYPE 0x1L\nFILESUBTYPE 0x0L\nBEGIN\n  BLOCK \"StringFileInfo\"\n  BEGIN\n    BLOCK \"080404b0\"\n    BEGIN\n      VALUE \"CompanyName\", \"幕间\"\n      VALUE \"FileDescription\", \"幕间 · 原生聆听室\"\n      VALUE \"FileVersion\", \"{version}\"\n      VALUE \"InternalName\", \"muran\"\n      VALUE \"OriginalFilename\", \"muran.exe\"\n      VALUE \"ProductName\", \"幕间\"\n      VALUE \"ProductVersion\", \"{version}\"\n    END\n  END\n  BLOCK \"VarFileInfo\"\n  BEGIN\n    VALUE \"Translation\", 0x0804, 1200\n  END\nEND\n"
    );
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"));
    let rc_path = out_dir.join("muran-resource.rc");
    std::fs::write(&rc_path, rc).expect("write Windows resource script");
    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .expect("embed Windows icon and version resources");
}
