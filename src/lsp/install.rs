//! Getting the language servers: pinned npm packages in oxishell's own data
//! folder, downloaded only after the user agreed.
//!
//! `npm ci` with the lock files in `locks/` accepts only the packages whose
//! checksums are listed there, and `--ignore-scripts` runs none of their code.
//! TypeScript's server is a native program; Pyright runs on Node.

use super::Lang;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// Why a server can't start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Missing {
    /// Not downloaded yet.
    Server,
    /// Neither `npm` nor `node` where we look for it.
    Node,
}

struct Package {
    /// Folder name prefix, and the version in the lock file.
    name: &'static str,
    version: &'static str,
    manifest: &'static str,
    lock: &'static str,
}

fn package(lang: Lang) -> Package {
    match lang {
        Lang::Python => Package {
            name: "python",
            version: "1.1.414",
            manifest: include_str!("locks/python/package.json"),
            lock: include_str!("locks/python/package-lock.json"),
        },
        Lang::TypeScript => Package {
            name: "typescript",
            version: "7.1.2",
            manifest: include_str!("locks/typescript/package.json"),
            lock: include_str!("locks/typescript/package-lock.json"),
        },
    }
}

/// What the setup question names: the package and its version.
pub fn describe(lang: Lang) -> String {
    let version = package(lang).version;
    match lang {
        Lang::Python => format!("Pyright {version}"),
        Lang::TypeScript => format!("TypeScript {version}"),
    }
}

fn servers_dir() -> PathBuf {
    crate::paths::data_dir().join("language-servers")
}

fn dir_of(base: &Path, lang: Lang) -> PathBuf {
    let p = package(lang);
    base.join(format!("{}-{}", p.name, p.version))
}

/// The file that starts the server, inside its folder.
fn entry(lang: Lang) -> PathBuf {
    match lang {
        Lang::Python => "node_modules/pyright/langserver.index.js".into(),
        Lang::TypeScript => {
            let os = if cfg!(target_os = "macos") { "darwin" } else { "linux" };
            let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
            format!("node_modules/@typescript/typescript-{os}-{arch}/lib/tsc").into()
        }
    }
}

/// The command that starts the server of `lang`.
pub fn command(lang: Lang) -> Result<Vec<String>, Missing> {
    let entry = dir_of(&servers_dir(), lang).join(entry(lang));
    if !entry.is_file() {
        return Err(Missing::Server);
    }
    let entry = entry.to_string_lossy().into_owned();
    Ok(match lang {
        Lang::Python => {
            let node = find_tool("node").ok_or(Missing::Node)?;
            vec![node.to_string_lossy().into_owned(), entry, "--stdio".into()]
        }
        Lang::TypeScript => vec![entry, "--lsp".into(), "--stdio".into()],
    })
}

/// Download the server of `lang`. Blocking: takes as long as the network does.
pub fn install(lang: Lang) -> Result<(), String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock().map_err(|e| e.to_string())?;
    if command(lang) != Err(Missing::Server) {
        return Ok(());
    }
    let npm = find_tool("npm").ok_or("npm was not found. Install Node.js, then try again.")?;
    install_with(&npm, &servers_dir(), lang)
}

fn install_with(npm: &Path, base: &Path, lang: Lang) -> Result<(), String> {
    let io = |e: std::io::Error| format!("Couldn't write to {}: {e}", base.display());
    let p = package(lang);
    let target = dir_of(base, lang);
    // Into a folder of its own, renamed when complete: a download that stops
    // halfway is never taken for a server.
    let partial = base.join(format!(".{}-{}", p.name, std::process::id()));
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial).map_err(io)?;
    let result = (|| {
        std::fs::write(partial.join("package.json"), p.manifest).map_err(io)?;
        std::fs::write(partial.join("package-lock.json"), p.lock).map_err(io)?;
        let mut cmd = Command::new(npm);
        cmd.args(["ci", "--ignore-scripts", "--no-audit", "--no-fund", "--no-update-notifier"]);
        cmd.args(["--fetch-retries=1", "--fetch-timeout=60000"]);
        if lang == Lang::Python {
            // Only a file watcher for macOS, which the server does without.
            cmd.arg("--omit=optional");
        }
        // npm is a Node script: it needs the `node` beside it.
        let mut path = npm.parent().map(|d| d.as_os_str().to_owned()).unwrap_or_default();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let out = cmd
            .env("PATH", path)
            .current_dir(&partial)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("Couldn't run npm: {e}"))?;
        if !out.status.success() {
            return Err(npm_error(&String::from_utf8_lossy(&out.stderr)));
        }
        if !partial.join(entry(lang)).is_file() {
            return Err(format!("{} has no version for this computer.", describe(lang)));
        }
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&partial, &target).map_err(io)
    })();
    let _ = std::fs::remove_dir_all(&partial);
    if result.is_ok() {
        remove_older(base, lang);
    }
    result
}

/// Versions that earlier releases of oxishell used.
fn remove_older(base: &Path, lang: Lang) {
    let keep = dir_of(base, lang);
    let prefix = format!("{}-", package(lang).name);
    for entry in std::fs::read_dir(base).into_iter().flatten().flatten() {
        if entry.path() != keep && entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The line of npm's output that says what went wrong.
fn npm_error(stderr: &str) -> String {
    let lines = || {
        stderr.lines().filter_map(|l| {
            let l = l.strip_prefix("npm error ").or_else(|| l.strip_prefix("npm ERR! "))?;
            (!l.starts_with("code ") && !l.starts_with("A complete log")).then_some(l.trim())
        })
    };
    if ["ENOTFOUND", "EAI_AGAIN", "ECONNREFUSED", "ETIMEDOUT"]
        .iter()
        .any(|c| stderr.contains(c))
    {
        return "Couldn't reach the npm registry. Check your connection and try again.".into();
    }
    let line = lines().find(|l| !l.is_empty()).unwrap_or("npm failed");
    format!("Download failed: {}", line.chars().take(160).collect::<String>())
}

/// Find `node` or `npm`: on `PATH`, else where version managers and Homebrew
/// put them. An app started from the desktop doesn't get the `PATH` that nvm
/// and the like set up in the shell's startup files.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
    dirs.extend(manager_dirs(&crate::paths::home()));
    dirs.into_iter().map(|d| d.join(name)).find(|f| is_program(f))
}

fn manager_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let fnm = if cfg!(target_os = "macos") {
        "Library/Application Support/fnm/node-versions"
    } else {
        ".local/share/fnm/node-versions"
    };
    for (versions, bin) in [(".nvm/versions/node", "bin"), (fnm, "installation/bin")] {
        let mut found: Vec<(Vec<u32>, PathBuf)> = std::fs::read_dir(home.join(versions))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((version(e.file_name().to_str()?)?, e.path().join(bin))))
            .collect();
        found.sort();
        dirs.extend(found.into_iter().rev().map(|(_, dir)| dir));
    }
    dirs.extend([".volta/bin", ".local/share/mise/shims", ".asdf/shims", ".local/bin"].map(|d| home.join(d)));
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    dirs
}

/// `v24.2.0` → [24, 2, 0], so that v24 sorts after v9.
fn version(name: &str) -> Option<Vec<u32>> {
    name.strip_prefix('v')?.split('.').map(|n| n.parse().ok()).collect()
}

fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxishell-install-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn program(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn lock_files_pin_the_described_versions_with_checksums() {
        for lang in [Lang::Python, Lang::TypeScript] {
            let p = package(lang);
            let lock: serde_json::Value = serde_json::from_str(p.lock).unwrap();
            let name = if lang == Lang::Python { "pyright" } else { "typescript" };
            assert_eq!(lock["packages"][format!("node_modules/{name}")]["version"], p.version);
            assert!(p.manifest.contains(&format!("\"{name}\": \"{}\"", p.version)));
            for (key, entry) in lock["packages"].as_object().unwrap().iter().filter(|(k, _)| !k.is_empty()) {
                assert!(entry["integrity"].as_str().is_some_and(|i| i.starts_with("sha512-")), "{key}");
                assert!(
                    entry["resolved"].as_str().unwrap().starts_with("https://registry.npmjs.org/"),
                    "{key}"
                );
            }
        }
        // Every platform oxishell ships for.
        for os in ["linux-x64", "linux-arm64", "darwin-arm64"] {
            assert!(
                package(Lang::TypeScript).lock.contains(&format!("@typescript/typescript-{os}\"")),
                "{os}"
            );
        }
    }

    #[test]
    fn the_newest_nvm_node_is_found() {
        let home = temp("nvm");
        for v in ["v9.11.2", "v24.2.0", "v24.10.0", "system"] {
            program(&home.join(".nvm/versions/node").join(v).join("bin/node"), "");
        }
        let dirs = manager_dirs(&home);
        assert_eq!(dirs[0], home.join(".nvm/versions/node/v24.10.0/bin"));
        assert_eq!(dirs[2], home.join(".nvm/versions/node/v9.11.2/bin"));
        assert!(dirs.contains(&home.join(".volta/bin")));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_complete_download_is_moved_in_place_and_older_versions_go() {
        let base = temp("ok");
        let made = entry(Lang::TypeScript);
        let npm = base.join("bin/npm");
        let script = format!(
            "#!/bin/sh\n[ \"$1 $2\" = 'ci --ignore-scripts' ] && [ -s package-lock.json ] || exit 1\nmkdir -p '{}' && touch '{}'\n",
            made.parent().unwrap().display(),
            made.display()
        );
        program(&npm, &script);
        std::fs::create_dir_all(base.join("typescript-6.0.0")).unwrap();
        std::fs::create_dir_all(base.join("python-1.0.0")).unwrap();
        install_with(&npm, &base, Lang::TypeScript).unwrap();
        assert!(dir_of(&base, Lang::TypeScript).join(made).is_file());
        assert!(!base.join("typescript-6.0.0").exists());
        assert!(base.join("python-1.0.0").exists(), "another language's server stays");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_failed_download_leaves_nothing_and_says_why() {
        let base = temp("fail");
        let npm = base.join("bin/npm");
        program(&npm, "#!/bin/sh\ntouch half\necho 'npm error code ENOTFOUND' >&2\nexit 1\n");
        let error = install_with(&npm, &base, Lang::Python).unwrap_err();
        assert!(error.contains("npm registry"), "{error}");
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 1, "only bin/ is left");
        program(&npm, "#!/bin/sh\nexit 0\n");
        assert!(install_with(&npm, &base, Lang::Python)
            .unwrap_err()
            .contains("no version for this computer"));
        assert_eq!(
            npm_error("npm error code EINTEGRITY\nnpm error sha512-x integrity checksum failed\n"),
            "Download failed: sha512-x integrity checksum failed"
        );
        assert_eq!(npm_error(""), "Download failed: npm failed");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
