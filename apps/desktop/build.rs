use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/anvil.ico");
    println!("cargo:rerun-if-changed=assets/anvil.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let resource_compiler = find_resource_compiler()
        .expect("Windows SDK rc.exe is required to embed the Anvil application icon");
    let resource = out_dir.join("anvil.res");
    let status = Command::new(&resource_compiler)
        .current_dir(manifest_dir.join("assets"))
        .arg("/nologo")
        .arg("/fo")
        .arg(&resource)
        .arg("anvil.rc")
        .status()
        .unwrap_or_else(|error| {
            panic!(
                "failed to run resource compiler {}: {error}",
                resource_compiler.display()
            )
        });
    if !status.success() {
        panic!(
            "resource compiler {} failed with {status}",
            resource_compiler.display()
        );
    }
    println!(
        "cargo:rustc-link-arg-bin=anvil-desktop={}",
        resource.display()
    );
}

fn find_resource_compiler() -> Option<PathBuf> {
    if let Some(explicit) = env::var_os("RC") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }

    let mut roots = Vec::new();
    if let Some(sdk) = env::var_os("WindowsSdkDir") {
        roots.push(PathBuf::from(sdk).join("bin"));
    }
    for variable in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(program_files) = env::var_os(variable) {
            roots.push(
                PathBuf::from(program_files)
                    .join("Windows Kits")
                    .join("10")
                    .join("bin"),
            );
        }
    }
    for root in roots {
        if let Some(path) = find_rc_in_bin(&root) {
            return Some(path);
        }
    }

    let path = PathBuf::from("rc.exe");
    Command::new(&path)
        .arg("/?")
        .status()
        .ok()
        .filter(|status| status.success() || status.code() == Some(1))
        .map(|_| path)
}

fn find_rc_in_bin(bin: &Path) -> Option<PathBuf> {
    let mut versions: Vec<PathBuf> = std::fs::read_dir(bin)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    versions.sort();
    versions.reverse();
    for version in versions {
        for arch in ["x64", "arm64", "x86"] {
            let candidate = version.join(arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}
