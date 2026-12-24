//! Move a file or folder to the system trash, and put it back.
//!
//! Linux: GIO moves it to the freedesktop.org trash; the matching `.trashinfo`
//! file says where it went. macOS: `NSFileManager`, which returns the new place
//! and shows the item in Finder's Trash.

use std::path::{Path, PathBuf};

/// Something in the trash that can be put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed {
    /// Where it was.
    from: PathBuf,
    /// Where it is now, if that could be found out.
    now: Option<PathBuf>,
    /// The `.trashinfo` file to delete with it (Linux).
    info: Option<PathBuf>,
}

impl Trashed {
    pub fn can_restore(&self) -> bool {
        self.now.is_some()
    }

    /// Put it back where it was. Never replaces something there. Blocking.
    pub fn restore(&self) -> Result<(), String> {
        let name = self.from.file_name().unwrap_or_default().to_string_lossy();
        let now = self
            .now
            .as_ref()
            .ok_or_else(|| format!("“{name}” has to be restored from the Trash"))?;
        if std::fs::symlink_metadata(&self.from).is_ok() {
            return Err(format!("“{name}” exists again, so the old one stays in the Trash"));
        }
        std::fs::rename(now, &self.from).map_err(|err| format!("Couldn't restore “{name}”: {err}"))?;
        if let Some(info) = &self.info {
            let _ = std::fs::remove_file(info);
        }
        Ok(())
    }
}

/// Move `path` to the trash. Blocking.
#[cfg(not(target_os = "macos"))]
pub fn trash(path: &Path) -> Result<Trashed, String> {
    use gtk4::gio::{self, prelude::FileExt};
    gio::File::for_path(path)
        .trash(gio::Cancellable::NONE)
        .map_err(|err| err.message().to_string())?;
    let found = trash_dirs(path).into_iter().find_map(|(dir, top)| find_info(&dir, &top, path));
    let (now, info) = found.map_or((None, None), |(now, info)| (Some(now), Some(info)));
    Ok(Trashed {
        from: path.to_path_buf(),
        now,
        info,
    })
}

/// The trash folders `path` can have gone to, with the folder that relative
/// `Path=` lines in them start from.
#[cfg(not(target_os = "macos"))]
fn trash_dirs(path: &Path) -> Vec<(PathBuf, PathBuf)> {
    use std::os::unix::fs::MetadataExt;
    // The home trash, where GIO looks for it.
    let mut dirs = vec![(gtk4::glib::user_data_dir().join("Trash"), PathBuf::from("/"))];
    // The top folder of the file's own disk, for files outside the home disk.
    let device = |p: &Path| std::fs::symlink_metadata(p).ok().map(|m| m.dev());
    if let Some(parent) = path.parent() {
        let own = device(parent);
        if let Some(top) = parent.ancestors().take_while(|a| device(a) == own).last() {
            // SAFETY: getuid has no preconditions and cannot fail.
            let uid = unsafe { libc::getuid() };
            dirs.push((top.join(format!(".Trash/{uid}")), top.to_path_buf()));
            dirs.push((top.join(format!(".Trash-{uid}")), top.to_path_buf()));
        }
    }
    dirs
}

/// The newest item in the trash folder `dir` that came from `path`:
/// `(the item, its .trashinfo)`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn find_info(dir: &Path, top: &Path, path: &Path) -> Option<(PathBuf, PathBuf)> {
    // GIO records the path with its parent folder's links resolved.
    let real = path
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .and_then(|p| Some(p.join(path.file_name()?)));
    std::fs::read_dir(dir.join("info"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let info = entry.path();
            let (from, date) = parse_info(&std::fs::read_to_string(&info).ok()?)?;
            let from = top.join(from);
            if from != path && Some(&from) != real.as_ref() {
                return None;
            }
            let item = dir.join("files").join(info.file_stem()?);
            std::fs::symlink_metadata(&item).ok()?;
            let written = entry.metadata().and_then(|m| m.modified()).ok()?;
            Some(((date, written), (item, info)))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, found)| found)
}

/// `Path` (percent-decoded) and `DeletionDate` of a `.trashinfo` file.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn parse_info(text: &str) -> Option<(PathBuf, String)> {
    let field = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
    let mut bytes = Vec::new();
    let mut rest = field("Path")?.bytes();
    while let Some(b) = rest.next() {
        if b == b'%' {
            let hex = [rest.next()?, rest.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    use std::os::unix::ffi::OsStringExt;
    let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    Some((path, field("DeletionDate").unwrap_or_default().to_string()))
}

/// Move `path` to the trash. Blocking.
#[cfg(target_os = "macos")]
pub fn trash(path: &Path) -> Result<Trashed, String> {
    crate::platform::macos::trash_item(path).map(|now| Trashed {
        from: path.to_path_buf(),
        now,
        info: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxishell-trash-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn trashinfo_paths_are_decoded() {
        let text = "[Trash Info]\nPath=/home/me/my%20notes%C3%A9.md\nDeletionDate=2026-12-24T10:00:00\n";
        assert_eq!(
            parse_info(text).unwrap(),
            (PathBuf::from("/home/me/my notesé.md"), "2026-12-24T10:00:00".to_string())
        );
        assert_eq!(parse_info("[Trash Info]\n"), None);
        assert_eq!(parse_info("Path=/bad%2"), None);
    }

    #[test]
    fn the_newest_of_two_trashed_files_with_one_name_is_found_and_restored() {
        let d = dir("restore");
        let trash = d.join("Trash");
        std::fs::create_dir_all(trash.join("info")).unwrap();
        std::fs::create_dir_all(trash.join("files")).unwrap();
        let from = d.join("a.txt");
        for (name, day) in [("a.txt", 1), ("a.2.txt", 2)] {
            std::fs::write(trash.join("files").join(name), name).unwrap();
            let info = format!("[Trash Info]\nPath={}\nDeletionDate=2026-12-0{day}T10:00:00\n", from.display());
            std::fs::write(trash.join("info").join(format!("{name}.trashinfo")), info).unwrap();
        }
        let (now, info) = find_info(&trash, Path::new("/"), &from).unwrap();
        assert_eq!(now, trash.join("files/a.2.txt"));
        let item = Trashed {
            from: from.clone(),
            now: Some(now),
            info: Some(info.clone()),
        };
        // Something took the name meanwhile: nothing is replaced.
        std::fs::write(&from, "new").unwrap();
        assert!(item.restore().is_err());
        assert_eq!(std::fs::read_to_string(&from).unwrap(), "new");
        std::fs::remove_file(&from).unwrap();
        item.restore().unwrap();
        assert_eq!(std::fs::read_to_string(&from).unwrap(), "a.2.txt");
        assert!(!info.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
