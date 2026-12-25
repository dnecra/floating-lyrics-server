//! Builds the Svelte client as part of `cargo build` and copies the result to
//! `$OUT_DIR/lyric-client/`, which `static_files.rs` embeds into the server
//! executable (rust-embed). The release exe is therefore a single file that
//! serves the client at http://localhost:1312/lyrics/.
//!
//! The client is rebuilt on every cargo invocation: there is no way to skip it.
//!
//! Environment:
//!   LYRIC_CLIENT_DIR     path to the Svelte project
//!                        (default: <repo>/client)

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, io};

fn main() {
    println!("cargo:rerun-if-env-changed=LYRIC_CLIENT_DIR");
    println!("cargo:rerun-if-env-changed=LYRIC_SKIP_CLIENT_BUILD");

    // rust-embed needs this folder to exist before the crate is compiled.
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let dest = out_dir.join("lyric-client");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir.join("..").join("..");
    let Some(client_dir) = find_client_dir(&workspace_root) else {
        panic!(
            "Svelte client not found: expected <repo>/client or LYRIC_CLIENT_DIR. \
             The server always embeds a fresh client build."
        );
    };

    for path in [
        "src",
        "static",
        "public",
        "index.html",
        "package.json",
        "package-lock.json",
        "vite.config.ts",
        "tsconfig.json",
    ] {
        let p = client_dir.join(path);
        if p.exists() {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }

    let skip = env::var("LYRIC_SKIP_CLIENT_BUILD")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if skip {
        fs::create_dir_all(&dest).unwrap();
        let built = client_dir.join("build");
        if built.join("lyrics").join("index.html").is_file() {
            let _ = fs::remove_dir_all(&dest);
            fs::create_dir_all(&dest).unwrap();
            copy_dir(&built, &dest).unwrap_or_else(|e| panic!("copying client build failed: {e}"));
        }
        return;
    }

    if dest.exists() {
        fs::remove_dir_all(&dest)
            .unwrap_or_else(|e| panic!("cannot clear {}: {e}", dest.display()));
    }
    fs::create_dir_all(&dest).unwrap();

    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };

    if !client_dir.join("node_modules").is_dir() {
        let install = if client_dir.join("package-lock.json").is_file() {
            "ci"
        } else {
            "install"
        };
        run(npm, &[install, "--no-audit", "--no-fund"], &client_dir);
    }
    run(npm, &["run", "build"], &client_dir);

    // Vite emits to build/lyrics, so build/ is the public dir.
    let built = client_dir.join("build");
    if !built.join("lyrics").join("index.html").is_file() {
        panic!(
            "Svelte build finished but {} is missing",
            built.join("lyrics").join("index.html").display()
        );
    }

    // Embedded layout mirrors the URL space: lyric-client/lyrics/...
    copy_dir(&built, &dest).unwrap_or_else(|e| panic!("copying client build failed: {e}"));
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
