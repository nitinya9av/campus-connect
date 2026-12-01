use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let Ok(entries) = fs::read_dir(kits_bin) else {
        return None;
    };
    let mut versions: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path().join(r"x64\rc.exe")))
        .filter(|p| p.exists())
        .collect();
    versions.sort();
    versions.pop()
}

fn parse_version_parts(ver: &str) -> [u16; 4] {
    let mut parts = [0u16; 4];
    for (idx, seg) in ver.split('.').take(4).enumerate() {
        let digits: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
        parts[idx] = digits.parse().unwrap_or(0);
    }
    parts
}

fn escape_rc_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\"\"")
}

fn main() {
    println!("cargo:rerun-if-changed=app.ico");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=Cargo.toml");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = manifest_dir.join("app.ico");
    let manifest = manifest_dir.join("app.manifest");
    if !ico.exists() || !manifest.exists() {
        panic!("Missing app.ico or app.manifest in {}", manifest_dir.display());
    }

    let rc_exe = find_rc_exe().expect("Windows SDK rc.exe not found under Program Files (x86)\\Windows Kits\\10\\bin");

    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "2.0.0".to_string());
    let [v1, v2, v3, v4] = parse_version_parts(&pkg_ver);
    let ver_str = format!("{v1}.{v2}.{v3}.{v4}");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_file = out_dir.join("app.rc");
    let res_file = out_dir.join("app.res");

    let rc_content = format!(
        r#"1 ICON "{ico}"
1 24 "{manifest}"

1 VERSIONINFO
FILEVERSION {v1},{v2},{v3},{v4}
PRODUCTVERSION {v1},{v2},{v3},{v4}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Nitin Yadav\0"
            VALUE "FileDescription", "Wi-Fi Auto-Login utility for Central University of Rajasthan\0"
            VALUE "FileVersion", "{ver_str}\0"
            VALUE "InternalName", "campus-connect.exe\0"
            VALUE "LegalCopyright", "Copyright (c) 2026 Nitin Yadav\0"
            VALUE "OriginalFilename", "campus-connect.exe\0"
            VALUE "ProductName", "CURAJ Campus Connect\0"
            VALUE "ProductVersion", "{ver_str}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#,
        ico = escape_rc_str(&ico.display().to_string()),
        manifest = escape_rc_str(&manifest.display().to_string()),
    );
    fs::write(&rc_file, rc_content).expect("Failed to write app.rc");

    let status = Command::new(&rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res_file)
        .arg(&rc_file)
        .status()
        .expect("Failed to execute rc.exe");

    if !status.success() || !res_file.exists() {
        panic!("rc.exe failed with status: {status}");
    }

    println!("cargo:rustc-link-arg-bins={}", res_file.display());
}
