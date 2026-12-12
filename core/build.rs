use std::{path::Path, process::Command};

/// Embed Git HEAD and track ref changes so a rebuild refreshes the version.
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // A linked worktree has its own HEAD and shares branch refs with the main checkout.
    watch_git_path("HEAD");
    if let Some(reference) = git(&["symbolic-ref", "--quiet", "HEAD"]) {
        watch_git_path(&reference);
        if let Some(path) = git(&["rev-parse", "--git-path", "packed-refs"])
            && Path::new(&path).is_file()
        {
            println!("cargo::rerun-if-changed={path}");
        }
    }
    watch_reftables();

    let revision = git(&["rev-parse", "--verify", "--short=8", "HEAD"])
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo::rustc-env=HIPPO_BUILD_COMMIT={revision}");
}

/// Run Git against the build checkout and return its nonempty output.
fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let value = value.trim_end_matches(['\n', '\r']);
    (!value.is_empty()).then(|| value.to_owned())
}

/// Track the worktree-specific path Git resolves for a ref.
fn watch_git_path(name: &str) {
    if let Some(path) = git(&["rev-parse", "--git-path", name]) {
        // Watch the parent of a packed ref so creating a new loose ref is detected.
        if let Some(path) = Path::new(&path).ancestors().find(|path| path.exists()) {
            println!("cargo::rerun-if-changed={}", path.display());
        }
    }
}

/// Track Git's ref catalogs when the repository uses reftables.
fn watch_reftables() {
    let worktree = git(&["rev-parse", "--git-dir"]);
    let common = git(&["rev-parse", "--git-common-dir"]);
    for directory in worktree.iter().chain(common.iter()) {
        let catalog = Path::new(directory).join("reftable/tables.list");
        if catalog.is_file() {
            println!("cargo::rerun-if-changed={}", catalog.display());
        }
    }
}
