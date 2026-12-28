//! Puts the icon, the version and the request for administrator rights into the program file.

use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo::rerun-if-changed=assets");
    if env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = version.split(['.', '-']).take(3).collect::<Vec<_>>().join(",");
    let assets = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets");
    let file = |name: &str| assets.join(name).display().to_string().replace('\\', "/");
    let script = format!(
        r#"1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 0x1
{{
  BLOCK "StringFileInfo"
  {{
    BLOCK "040904B0"
    {{
      VALUE "CompanyName", "OpenFFBridge contributors"
      VALUE "FileDescription", "OpenFFBridge"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "OpenFFBridge"
      VALUE "LegalCopyright", "(C) 2026 OpenFFBridge contributors, GPL-3.0-or-later"
      VALUE "OriginalFilename", "OpenFFBridge.exe"
      VALUE "ProductName", "OpenFFBridge"
      VALUE "ProductVersion", "{version}"
    }}
  }}
  BLOCK "VarFileInfo"
  {{
    VALUE "Translation", 0x409, 1200
  }}
}}
"#,
        icon = file("icon.ico"),
        manifest = file("app.manifest"),
    );
    let path = Path::new(&env::var("OUT_DIR").unwrap()).join("app.rc");
    fs::write(&path, script).unwrap();
    if env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc") {
        // The program runs as administrator, often from a downloads folder. It must only ever load
        // Windows' own libraries, never one that somebody put next to it.
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    embed_resource::compile_for(&path, ["OpenFFBridge"], embed_resource::NONE).manifest_required().unwrap();
}
