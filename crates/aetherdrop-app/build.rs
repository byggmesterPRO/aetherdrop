use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = manifest.join("assets").join("aetherdrop.ico");

    println!("cargo:rerun-if-changed={}", ico.display());

    if !ico.is_file() {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("aetherdrop.rc");
    let res_obj = out_dir.join("aetherdrop_res.o");

    let ico_escaped = ico.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!("1 ICON \"{ico_escaped}\"\n");
    fs::write(&rc_path, rc_content).expect("failed to write aetherdrop.rc");

    let status = Command::new("windres")
        .args(["-i"])
        .arg(&rc_path)
        .args(["-o"])
        .arg(&res_obj)
        .args(["-O", "coff"])
        .status();

    if let Ok(s) = status {
        if s.success() && res_obj.is_file() {
            println!("cargo:rustc-link-arg-bin=AetherDrop={}", res_obj.display());
        }
    }
}
