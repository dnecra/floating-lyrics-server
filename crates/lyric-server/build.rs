//! Builds the Svelte client as part of `cargo build` and copies the result to
//! `<target>/<profile>/lyric-client/`, where `config::default_public_dir`
//! looks for it (next to the executable). The server then serves it at
//! http://localhost:1312/lyrics/.
//!
//! Environment:
//!   LYRIC_CLIENT_DIR     path to the Svelte project
//!                        (default: <repo>/client)
//!   SKIP_CLIENT_BUILD=1  don't run npm at all (server-only builds, CI)

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, io};

fn main() {
    println!("cargo:rerun-if-env-changed=LYRIC_CLIENT_DIR");
    println!("cargo:rerun-if-env-changed=SKIP_CLIENT_BUILD");

    if env::var("SKIP_CLIENT_BUILD").map(|v| v == "1").unwrap_or(false) {
        println!("cargo:warning=SKIP_CLIENT_BUILD=1: not building the Svelte client");
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir.join("..").join("..");
    let Some(client_dir) = find_client_dir(&workspace_root) else {
        println!(
            "cargo:warning=Svelte client not found (set LYRIC_CLIENT_DIR); \
             the server will fall back to lyrics.html"
        );
        return;
    };

    for path in ["src", "static", "package.json", "package-lock.json", "vite.config.ts", "tsconfig.json"] {
        let p = client_dir.join(path);
        if p.exists() {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }

    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };

    if !client_dir.join("node_modules").is_dir() {
        let install = if client_dir.join("package-lock.json").is_file() { "ci" } else { "install" };
        run(npm, &[install, "--no-audit", "--no-fund"], &client_dir);
    }
    run(npm, &["run", "build"], &client_dir);

    // The client's adapter writes to build/lyrics, so build/ is the public dir.
    let built = client_dir.join("build");
    if !built.join("lyrics").join("index.html").is_file() {
        panic!(
            "Svelte build finished but {} is missing",
            built.join("lyrics").join("index.html").display()
        );
    }

    // OUT_DIR = target/<profile>/build/lyric-server-<hash>/out -> target/<profile>
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let profile_dir = out_dir.ancestors().nth(3).expect("unexpected OUT_DIR layout");
    let dest = profile_dir.join("lyric-client");

    if dest.exists() {
        fs::remove_dir_all(&dest)
            .unwrap_or_else(|e| panic!("cannot clear {} (is the server still running?): {e}", dest.display()));
    }
    copy_dir(&built, &dest).unwrap_or_else(|e| panic!("copying client build failed: {e}"));
    println!("cargo:warning=Svelte client copied to {}", dest.display());
}

fn find_client_dir(workspace_root: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(dir) = env::var("LYRIC_CLIENT_DIR") {
        candidates.push(PathBuf::from(dir));
    }
    candidates.push(workspace_root.join("client"));
    candidates.into_iter().find(|p| p.join("package.json").is_file())
}

fn run(program: &str, args: &[&str], cwd: &Path) {
    let status = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .status()
        .unwrap_or_else(|e| panic!("failed to run `{program}` (is Node.js installed?): {e}"));
    if !status.success() {
        panic!("`{program} {}` failed in {}", args.join(" "), cwd.display());
    }
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}
