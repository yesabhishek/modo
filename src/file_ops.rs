//! Renaming, moving, and deleting from the file tree. Nothing here replaces
//! an existing file, and deleting goes through the system's Trash.
use std::{
    fs,
    path::{Path, PathBuf},
};

/// What this system calls the place deleted files go.
pub const TRASH: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "Trash"
};

/// A name for one file or folder, not a path to it.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.trim() != name
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', ':', '\0'])
        || Path::new(name).is_absolute()
    {
        return Err("Enter a name without folders or surrounding spaces.".into());
    }
    Ok(())
}

pub fn create_folder(parent: &Path, name: &str) -> Result<PathBuf, String> {
    check_name(name)?;
    let path = parent.join(name);
    fs::create_dir(&path).map_err(|error| format!("Cannot create {name}: {error}"))?;
    Ok(path)
}

/// Where `path` is after `from` became `to`, if that moved it.
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() {
        to.to_path_buf()
    } else {
        to.join(rest)
    })
}

/// Rename or move a file or folder. An existing `to` is left alone.
pub fn relocate(from: &Path, to: &Path) -> Result<(), String> {
    let name = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if to != from && to.starts_with(from) {
        return Err(format!("Cannot move {} into itself.", name(from)));
    }
    // `readme` to `README` finds itself where names ignore case.
    if fs::symlink_metadata(to).is_ok() && !same_entry(from, to) {
        return Err(format!("{} already exists there.", name(to)));
    }
    fs::rename(from, to).map_err(|error| format!("Cannot move {}: {error}", name(from)))
}

#[cfg(unix)]
fn same_entry(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

#[cfg(windows)]
fn same_entry(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Move a file or folder to the Trash. A link goes itself, not its target.
#[cfg(target_os = "macos")]
pub fn trash(path: &Path) -> Result<(), String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let path = path.to_str().ok_or("This name is not readable text.")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| error.localizedDescription().to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn trash(path: &Path) -> Result<(), String> {
    let gio = ["/usr/bin/gio", "/bin/gio", "/usr/local/bin/gio"]
        .into_iter()
        .find(|gio| Path::new(gio).is_file())
        .ok_or("gio, which moves files to the Trash, is not installed.")?;
    finish(
        std::process::Command::new(gio)
            .args(["trash", "--"])
            .arg(path),
    )
}

#[cfg(windows)]
pub fn trash(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let powershell = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| r"C:\Windows".into())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let folder = fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir());
    let method = if folder {
        "DeleteDirectory"
    } else {
        "DeleteFile"
    };
    // The path travels in the environment, so no name can be read as code.
    let script = format!(
        "$ErrorActionPreference = 'Stop'; Add-Type -AssemblyName Microsoft.VisualBasic; \
         [Microsoft.VisualBasic.FileIO.FileSystem]::{method}(\
         $env:MODO_TRASH_PATH, 'OnlyErrorDialogs', 'SendToRecycleBin')"
    );
    finish(
        std::process::Command::new(powershell)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .env("MODO_TRASH_PATH", dunce::simplified(path))
            .creation_flags(CREATE_NO_WINDOW),
    )
}

#[cfg(not(target_os = "macos"))]
fn finish(command: &mut std::process::Command) -> Result<(), String> {
    let output = command.output().map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(match error.lines().find(|line| !line.trim().is_empty()) {
        Some(line) => line.trim().to_owned(),
        None => "The system refused.".to_owned(),
    })
}

/// Delete for good, for places without a Trash. Links are not followed.
pub fn delete(path: &Path) -> Result<(), String> {
    let folder = fs::symlink_metadata(path)
        .map_err(|error| error.to_string())?
        .is_dir();
    if folder {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        assert!(relocate(&a, &b).unwrap_err().contains("already exists"));
        assert_eq!(fs::read_to_string(&a).unwrap(), "a");
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        let folder = create_folder(dir.path(), "folder").unwrap();
        relocate(&a, &folder.join("a.txt")).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "a");
    }

    #[test]
    fn a_name_can_change_only_its_case() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("readme"), "text").unwrap();
        relocate(&dir.path().join("readme"), &dir.path().join("README")).unwrap();
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["README"]);
    }

    #[test]
    fn a_folder_cannot_move_into_itself() {
        let dir = tempfile::tempdir().unwrap();
        let folder = create_folder(dir.path(), "folder").unwrap();
        assert!(relocate(&folder, &folder.join("inner")).is_err());
        assert!(folder.is_dir());
        // A longer name that starts the same is a different place.
        relocate(&folder, &dir.path().join("folder-2")).unwrap();
    }

    #[test]
    fn open_files_follow_their_folder() {
        let (from, to) = (Path::new("/p/old"), Path::new("/p/new"));
        let follow = |path: &str| moved(Path::new(path), from, to);
        assert_eq!(follow("/p/old"), Some("/p/new".into()));
        assert_eq!(follow("/p/old/a/b.rs"), Some("/p/new/a/b.rs".into()));
        assert_eq!(follow("/p/older.rs"), None);
    }

    #[test]
    fn names_are_not_paths() {
        for name in ["a.rs", ".env", "Dockerfile", "no extension", "日本.txt"] {
            check_name(name).unwrap();
        }
        for name in ["", " a", "a/b", r"a\b", "..", "."] {
            assert!(check_name(name).is_err(), "{name:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn deleting_a_link_keeps_what_it_points_to() {
        let dir = tempfile::tempdir().unwrap();
        let folder = create_folder(dir.path(), "folder").unwrap();
        fs::write(folder.join("kept.txt"), "").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&folder, &link).unwrap();
        delete(&link).unwrap();
        assert!(folder.join("kept.txt").exists());
        delete(&folder).unwrap();
        assert!(!folder.exists());
    }

    /// Only on build machines, to keep test files out of a developer's Trash.
    #[test]
    fn trash_takes_files_and_folders() {
        if std::env::var_os("CI").is_none() {
            return;
        }
        // Beside the build, which shares a disk with the home folder's Trash.
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let file = dir.path().join("it's a $test.txt");
        fs::write(&file, "text").unwrap();
        let folder = create_folder(dir.path(), "folder").unwrap();
        fs::write(folder.join("inner.txt"), "text").unwrap();
        trash(&file).unwrap();
        trash(&folder).unwrap();
        assert!(!file.exists() && !folder.exists());
        assert!(trash(&file).is_err(), "a missing file is reported");
    }
}
