#![forbid(unsafe_code)]

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(target_os = "linux")]
    linux::link_xkbcommon();
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{env, fs, path::PathBuf, process::Command};

    pub fn link_xkbcommon() {
        println!("cargo:rerun-if-env-changed=CC");
        if env::var_os("HOST") != env::var_os("TARGET") {
            return;
        }
        let cc = env::var_os("CC").unwrap_or_else(|| "cc".into());
        let locate = |name: &str| {
            let output = Command::new(&cc)
                .arg(format!("-print-file-name={name}"))
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let path = PathBuf::from(std::str::from_utf8(&output.stdout).ok()?.trim());
            path.is_absolute()
                .then(|| path.canonicalize().ok())
                .flatten()
        };
        if locate("libxkbcommon.so").is_some() {
            return;
        }
        let Some(runtime) = locate("libxkbcommon.so.0") else {
            return;
        };
        // Rune's binding needs only the runtime ABI. Supply the unversioned linker
        // input in the build directory when the system has no development symlink.
        let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"));
        let input = out.join("libxkbcommon.so");
        fs::write(input, format!("INPUT ( \"{}\" )\n", runtime.display()))
            .expect("write the local XKB linker input");
        println!("cargo:rerun-if-changed={}", runtime.display());
        println!("cargo:rustc-link-search=native={}", out.display());
    }
}
