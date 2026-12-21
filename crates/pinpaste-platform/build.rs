use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/updates/windows_helper.rs");
    println!("cargo:rerun-if-changed=src/updates/windows_common.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let rustc = env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"));
    let target = env::var("TARGET").expect("TARGET environment variable must be set");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR must be set"));
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));

    let helper_src = manifest_dir.join("src/updates/windows_helper.rs");
    let helper_bin = out_dir.join("pinpaste-update-helper.exe");

    compile_helper(&rustc, &target, &helper_src, &helper_bin);
}

fn compile_helper(rustc: &OsString, target: &str, src: &Path, out: &Path) {
    let mut cmd = Command::new(rustc);
    cmd.args([
        "--edition=2024",
        "--crate-name",
        "pinpaste_update_helper",
        "--crate-type",
        "bin",
        "--target",
        target,
        "-C",
        "opt-level=s",
        "-C",
        "panic=abort",
        "-C",
        "strip=symbols",
        "-D",
        "warnings",
    ]);

    let triple_env = target.to_ascii_uppercase().replace(['-', '.'], "_");
    let linker_key = format!("CARGO_TARGET_{triple_env}_LINKER");
    println!("cargo:rerun-if-env-changed={linker_key}");
    if let Some(linker) = env::var_os(&linker_key) {
        let mut arg = OsString::from("-Clinker=");
        arg.push(linker);
        cmd.arg(arg);
    }

    if env::var("CARGO_CFG_TARGET_FEATURE")
        .unwrap_or_default()
        .split(',')
        .any(|f| f == "crt-static")
    {
        cmd.arg("-Ctarget-feature=+crt-static");
    }

    cmd.arg(src).arg("-o").arg(out);

    let output = cmd
        .output()
        .expect("failed to invoke rustc for pinpaste-update-helper.exe");
    if !output.status.success() {
        panic!(
            "failed to compile pinpaste-update-helper.exe ({}):\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
