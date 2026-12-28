//! Compiles the icon, manifest and version details with the Windows SDK's own resource compiler.
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    for f in ["app.rc", "app.ico", "app.manifest"] {
        println!("cargo:rerun-if-changed={f}");
    }
    let bin = PathBuf::from(env::var("ProgramFiles(x86)").unwrap()).join(r"Windows Kits\10\bin");
    let mut found: Vec<PathBuf> = fs::read_dir(bin).expect("Windows SDK not found").flatten().map(|e| e.path().join(r"x64\rc.exe")).filter(|p| p.exists()).collect();
    found.sort();
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("app.res");
    let ok = Command::new(found.last().expect("rc.exe not found")).arg("/nologo").arg("/fo").arg(&out).arg("app.rc").status().unwrap().success();
    assert!(ok, "rc.exe failed");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}
