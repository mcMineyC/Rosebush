//! What the panel for choosing a file or a folder shows.
use std::fs;
use std::path::{Path, PathBuf};

/// More than anyone scrolls through, and each row takes memory.
const MAX_ROWS: usize = 400;

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub name: String,
    pub is_folder: bool,
    /// In bytes, for a file.
    pub size: u64,
}

/// The folders in this one, and the files whose names end in one of `extensions`, or all if there are none. `None` leaves out all files.
/// The second value says whether there were more.
pub fn list(folder: &Path, extensions: Option<&[String]>) -> std::io::Result<(Vec<Row>, bool)> {
    let wanted = |path: &Path| {
        extensions.is_some_and(|extensions| {
            let own = path.extension().unwrap_or_default().to_string_lossy();
            extensions.is_empty() || extensions.iter().any(|extension| extension.trim_start_matches('.').eq_ignore_ascii_case(&own))
        })
    };
    let mut rows = Vec::new();
    for entry in fs::read_dir(folder)?.flatten() {
        // A name that is no text could not be sent to anyone.
        let Ok(name) = entry.file_name().into_string() else { continue };
        let path = entry.path();
        // Follows links.
        let Ok(about) = fs::metadata(&path) else { continue };
        if !name.starts_with('.') && (about.is_dir() || (about.is_file() && wanted(&path))) {
            rows.push(Row { name, is_folder: about.is_dir(), size: about.len() });
        }
    }
    rows.sort_by_cached_key(|row| (!row.is_folder, row.name.to_lowercase()));
    let more = rows.len() > MAX_ROWS;
    rows.truncate(MAX_ROWS);
    Ok((rows, more))
}

pub fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{} kB", bytes / 1_000),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// With "~" for the home folder.
pub fn short(path: &Path) -> String {
    match home().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|home| home.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_come_first_and_other_files_not_at_all() {
        let folder = std::env::temp_dir().join(format!("rosebud-files-{}", std::process::id()));
        fs::create_dir_all(folder.join("zoo")).unwrap();
        for name in ["b.MP3", "a.wav", "notes.txt", ".hidden.mp3", "none"] {
            fs::write(folder.join(name), "12").unwrap();
        }
        let names = |extensions: Option<&[String]>| list(&folder, extensions).unwrap().0.into_iter().map(|row| row.name).collect::<Vec<_>>();
        assert_eq!(names(Some(&["mp3".into(), ".wav".into()])), ["zoo", "a.wav", "b.MP3"]);
        assert_eq!(names(Some(&[])).len(), 5);
        assert_eq!(names(None), ["zoo"]);
        assert!(list(&folder.join("nowhere"), None).is_err());
        assert_eq!((size(2), size(34_567), size(3_450_000)), ("2 B".into(), "34 kB".into(), "3.5 MB".into()));
        fs::remove_dir_all(folder).unwrap();
    }
}
