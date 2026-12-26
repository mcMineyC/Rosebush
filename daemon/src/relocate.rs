//! Moves everything that Rosebush keeps into a folder that someone chose, or back.
use rosebush_protocol::{location_file, write_private};
use std::fs::{self, DirBuilder};
use std::io::{Error, Result};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

/// Made in the folder that someone chose, so that nothing of theirs gets mixed up with it.
const NAME: &str = "Rosebush";
/// These stay in the usual folder.
const STAY: [&str; 2] = ["run", "location"];

/// Where the data would go. Makes sure that it can, and changes nothing else. `chosen` is empty for `home`, the usual folder.
pub fn prepare(from: &Path, home: &Path, chosen: &str) -> std::result::Result<PathBuf, String> {
    let to = if chosen.is_empty() {
        home.to_owned()
    } else {
        let chosen = Path::new(chosen);
        if !chosen.is_absolute() || !chosen.is_dir() {
            return Err("There is no such folder".into());
        }
        chosen.canonicalize().map_err(|error| error.to_string())?.join(NAME)
    };
    if is_same(&to, from) {
        return Err("The data is already there".into());
    }
    if [from, home].iter().any(|taken| to != *home && taken.canonicalize().is_ok_and(|taken| to.starts_with(taken))) {
        return Err("Choose a folder outside of Rosebush's own".into());
    }
    let existed = to.exists();
    if existed && !entries(&to).map_err(|error| error.to_string())?.is_empty() {
        return Err(format!("There already is something in {}", to.display()));
    }
    let checked = check(&to);
    if checked.is_err() && !existed {
        let _ = fs::remove_dir(&to);
    }
    checked.map(|()| to)
}

fn is_same(one: &Path, other: &Path) -> bool {
    matches!((fs::metadata(one), fs::metadata(other)), (Ok(one), Ok(other)) if (one.dev(), one.ino()) == (other.dev(), other.ino()))
}

/// Whether this place can hold programs, and files that only their owner may read.
fn check(folder: &Path) -> std::result::Result<(), String> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder).map_err(|error| format!("Rosebush cannot write there: {error}"))?;
    let probe = folder.join(".probe.json");
    let written = write_private(&probe, b"{}");
    let is_private = fs::metadata(&probe).is_ok_and(|about| about.mode() & 0o777 == 0o600);
    let _ = fs::remove_file(&probe);
    // Left over if it could be written but not be made private.
    let _ = fs::remove_file(probe.with_extension("json.tmp"));
    match written {
        Err(error) if error.raw_os_error() != Some(libc::EPERM) => Err(format!("Rosebush cannot write there: {error}")),
        Ok(()) if is_private => Ok(()),
        _ => Err("That disk cannot keep files private, as Home Assistant's access token has to be. Use one with a format such as ext4 or APFS".into()),
    }
}

/// Copies everything, and removes the old files only when the new ones are safely there. Nothing may write to them meanwhile.
pub fn move_data(from: &Path, home: &Path, to: &Path) -> std::result::Result<(), String> {
    let copied = || -> Result<()> {
        for name in entries(from)? {
            copy(&from.join(&name), &to.join(&name))?;
        }
        // SAFETY: a plain system call. The old files go next, so the new ones have to be on the disk.
        unsafe { libc::sync() };
        if to == home { fs::remove_file(location_file(home)) } else { write_private(&location_file(home), format!("{}\n", text(to)?).as_bytes()) }
    };
    let clear = |folder: &Path| {
        for name in entries(folder).unwrap_or_default() {
            let path = folder.join(name);
            let removed = if path.is_dir() && !path.is_symlink() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
            if let Err(error) = removed {
                log::error!("Could not remove {}: {error}", path.display());
            }
        }
        if folder != home {
            let _ = fs::remove_dir(folder);
        }
    };
    if let Err(error) = copied() {
        clear(to);
        return Err(format!("Could not move the data, so it stays where it was: {error}"));
    }
    clear(from);
    Ok(())
}

fn text(path: &Path) -> Result<&str> {
    path.to_str().filter(|path| !path.contains('\n')).ok_or_else(|| Error::other("the name of this folder has unusual characters"))
}

/// The names of what would move.
fn entries(folder: &Path) -> Result<Vec<std::ffi::OsString>> {
    let names = fs::read_dir(folder)?.map(|entry| entry.map(|entry| entry.file_name())).collect::<Result<Vec<_>>>()?;
    Ok(names.into_iter().filter(|name| !STAY.iter().any(|stays| name == stays) && name != ".DS_Store").collect())
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    let about = fs::symlink_metadata(from)?;
    let named = |error: Error| Error::new(error.kind(), format!("{}: {error}", from.display()));
    if about.is_symlink() {
        symlink(fs::read_link(from)?, to).map_err(named)
    } else if about.is_dir() {
        fs::create_dir(to).map_err(named)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
        // Last, because it may forbid writing.
        fs::set_permissions(to, fs::Permissions::from_mode(about.mode() & 0o777)).map_err(named)
    } else if about.is_file() {
        // With its permissions.
        fs::copy(from, to).map(|_| ()).map_err(named)
    } else {
        // A socket or the like, which means nothing without its program.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_moves_there_and_back() {
        let root = std::env::temp_dir().join(format!("rosebush-move-{}", std::process::id()));
        let (home, disk) = (root.join("home"), root.join("My disk"));
        for folder in [home.join("run"), home.join("apps/data/x"), disk.clone()] {
            fs::create_dir_all(folder).unwrap();
        }
        write_private(&home.join("daemon.json"), b"{}").unwrap();
        fs::write(home.join("apps/data/x/tool"), "run me").unwrap();
        fs::set_permissions(home.join("apps/data/x/tool"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("tool", home.join("apps/data/x/link")).unwrap();

        assert!(prepare(&home, &home, "").is_err(), "it is there already");
        assert!(prepare(&home, &home, home.join("apps").to_str().unwrap()).is_err(), "not into itself");
        assert!(prepare(&home, &home, root.join("nowhere").to_str().unwrap()).is_err());

        let to = prepare(&home, &home, disk.to_str().unwrap()).unwrap();
        assert_eq!(to, disk.canonicalize().unwrap().join(NAME));
        move_data(&home, &home, &to).unwrap();
        assert_eq!(fs::read_to_string(location_file(&home)).unwrap().trim_end(), to.to_str().unwrap());
        assert_eq!(entries(&home).unwrap().len(), 0, "nothing stays behind");
        assert!(home.join("run").exists() && !to.join("run").exists());
        let mode = |name: &str| fs::metadata(to.join(name)).unwrap().mode() & 0o777;
        assert_eq!((mode("daemon.json"), mode("apps/data/x/tool"), mode("")), (0o600, 0o755, 0o700));
        assert_eq!(fs::read_to_string(to.join("apps/data/x/link")).unwrap(), "run me");

        assert!(prepare(&to, &home, disk.to_str().unwrap()).is_err(), "it is there already");
        assert_eq!(prepare(&to, &home, "").unwrap(), home);
        move_data(&to, &home, &home).unwrap();
        assert!(home.join("daemon.json").exists() && !location_file(&home).exists() && !to.exists());

        fs::create_dir(disk.join(NAME)).unwrap();
        fs::write(disk.join(NAME).join("mine"), "").unwrap();
        assert!(prepare(&home, &home, disk.to_str().unwrap()).unwrap_err().contains("already is something"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failed_move_changes_nothing() {
        let root = std::env::temp_dir().join(format!("rosebush-move-failed-{}", std::process::id()));
        let (home, to) = (root.join("home"), root.join("to"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&to).unwrap();
        fs::write(home.join("a"), "a").unwrap();
        fs::write(home.join("secret"), "b").unwrap();
        fs::set_permissions(home.join("secret"), fs::Permissions::from_mode(0)).unwrap();
        assert!(move_data(&home, &home, &to).is_err());
        assert!(home.join("a").exists() && home.join("secret").exists() && !location_file(&home).exists() && !to.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
