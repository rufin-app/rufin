use std::{env, path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RUFIN_PACKAGE");
    println!("cargo:rerun-if-env-changed=RUFIN_COMMIT");
    println!("cargo:rerun-if-env-changed=RUFIN_VERSION");
    let package = env::var("RUFIN_PACKAGE").unwrap_or_default();
    // A recipe that builds from an archive has no repository to ask and names the commit itself.
    let describe = env::var("RUFIN_COMMIT")
        .ok()
        .filter(|commit| !commit.trim().is_empty())
        .or_else(repository_describe)
        .unwrap_or_default();
    // A Nightly build is told its version; Cargo.toml carries the last release's.
    let version = env::var("RUFIN_VERSION")
        .ok()
        .filter(|version| !version.trim().is_empty())
        .or_else(|| env::var("CARGO_PKG_VERSION").ok())
        .unwrap_or_default();
    println!("cargo:rustc-env=RUFIN_BUILD_VERSION={}", version.trim());
    println!("cargo:rustc-env=RUFIN_BUILD_PACKAGE={}", package.trim());
    println!("cargo:rustc-env=RUFIN_BUILD_DESCRIBE={}", describe.trim());
}

fn repository_describe() -> Option<String> {
    let source = env::var_os("CARGO_MANIFEST_DIR")?;
    let git = |arguments: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(&source)
            .args(arguments)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    // The stamp is made again when the checked-out commit changes, not on every edit.
    let directory = git(&["rev-parse", "--absolute-git-dir"])?;
    let head = git(&["symbolic-ref", "-q", "HEAD"]).unwrap_or_default();
    for file in ["HEAD", "packed-refs", &head] {
        let path = Path::new(&directory).join(file);
        if !file.is_empty() && path.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    git(&[
        "describe",
        "--tags",
        "--long",
        "--dirty",
        "--always",
        "--abbrev=7",
        "--match",
        "v[0-9]*",
    ])
}
