//! Unpacks the zip files that people drop, and looks after the folders of the apps.
use rosebush_protocol::apps::{AppStatus, Manifest, platform, shared_folder};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use zip::ZipArchive;

const MANIFEST: &str = "manifest.json";
/// Unpacked. A zip can claim to be small and still fill the disk.
const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_FILES: usize = 10_000;

#[derive(Clone)]
pub struct Folders {
    /// Holds everything below.
    root: PathBuf,
    /// Files that all apps share.
    shared: PathBuf,
}

impl Folders {
    pub fn new(data: &Path) -> std::io::Result<Self> {
        let folders = Self { root: data.join("apps"), shared: shared_folder(data) };
        for folder in [folders.root.clone(), folders.drop(), folders.installed(), folders.root.join("data"), folders.root.join("archive"), folders.shared.clone()] {
            fs::create_dir_all(&folder)?;
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
        }
        Ok(folders)
    }

    pub fn drop(&self) -> PathBuf {
        self.root.join("drop")
    }

    fn installed(&self) -> PathBuf {
        self.root.join("installed")
    }

    pub fn program(&self, app: &str) -> PathBuf {
        self.installed().join(app)
    }

    /// Stays when the app is updated.
    pub fn data(&self, app: &str) -> PathBuf {
        self.root.join("data").join(app)
    }

    pub fn shared(&self) -> &Path {
        &self.shared
    }

    pub fn settings(&self) -> PathBuf {
        self.root.join("apps.json")
    }

    /// The manifests of all installed apps.
    pub fn list(&self) -> Vec<Manifest> {
        let entries = fs::read_dir(self.installed()).into_iter().flatten().flatten();
        let names = entries.filter_map(|entry| entry.file_name().into_string().ok()).filter(|name| !name.starts_with('.'));
        let mut manifests: Vec<_> = names
            .filter_map(|name| match read_manifest(&self.program(&name)) {
                Ok(manifest) if manifest.id == name => Some(manifest),
                Ok(_) => None,
                Err(error) => {
                    log::error!("The app {name} is damaged: {error}");
                    None
                }
            })
            .collect();
        manifests.sort_by_key(|manifest| manifest.name.to_lowercase());
        manifests
    }

    /// Unpacks the zip beside the installed apps. Nothing else changes until `Unpacked::install`.
    pub fn unpack(&self, zip: &Path) -> Result<Unpacked, String> {
        let folder = self.installed().join(format!(".new-{}", uuid::Uuid::new_v4().simple()));
        let mut unpacked = Unpacked { manifest: None, folder };
        extract(zip, &unpacked.folder)?;
        unpacked.manifest = Some(read_manifest(&unpacked.folder)?);
        Ok(unpacked)
    }

    /// Puts the zip away. It may be the only copy that someone has.
    pub fn archive(&self, zip: &Path, manifest: &Manifest) {
        let version: String = manifest.version.chars().map(|letter| if letter.is_ascii_alphanumeric() || ".-_".contains(letter) { letter } else { '_' }).collect();
        if let Err(error) = fs::rename(zip, self.root.join("archive").join(format!("{}-{version}.zip", manifest.id))) {
            log::warn!("Could not put {} away: {error}", zip.display());
            let _ = fs::remove_file(zip);
        }
    }

    pub fn uninstall(&self, app: &str) -> std::io::Result<()> {
        fs::remove_dir_all(self.program(app))?;
        if self.data(app).exists() { fs::remove_dir_all(self.data(app)) } else { Ok(()) }
    }

    /// Finds a file that an app names. It can only be one of its own or a shared one.
    pub fn resolve(&self, app: &str, name: &str) -> Option<PathBuf> {
        [self.data(app), self.program(app), self.shared.clone()].iter().find_map(|folder| {
            let folder = folder.canonicalize().ok()?;
            let file = folder.join(name).canonicalize().ok()?;
            (file.starts_with(&folder) && file.is_file()).then_some(file)
        })
    }
}

/// Removes itself unless it gets installed.
pub struct Unpacked {
    manifest: Option<Manifest>,
    folder: PathBuf,
}

impl Drop for Unpacked {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl Unpacked {
    pub fn manifest(&self) -> &Manifest {
        self.manifest.as_ref().expect("read when it was unpacked")
    }

    /// Takes the place of an earlier version, whose programs must have stopped.
    pub fn install(self, folders: &Folders) -> std::io::Result<()> {
        let place = folders.program(&self.manifest().id);
        let old = self.folder.with_extension("old");
        if place.exists() {
            fs::rename(&place, &old)?;
        }
        if let Err(error) = fs::rename(&self.folder, &place) {
            let _ = fs::rename(&old, &place);
            return Err(error);
        }
        let _ = fs::remove_dir_all(old);
        Ok(())
    }
}

pub fn status(manifest: &Manifest) -> Option<AppStatus> {
    let platform = platform();
    let missing = manifest.daemons.iter().any(|daemon| daemon.command(&platform).is_none());
    // Android does not run programs that an app has unpacked itself.
    (missing || cfg!(target_os = "android")).then_some(AppStatus::Unsupported)
}

fn read_manifest(folder: &Path) -> Result<Manifest, String> {
    let contents = fs::read(folder.join(MANIFEST)).map_err(|_| format!("it has no {MANIFEST}"))?;
    let manifest: Manifest = serde_json::from_slice(&contents).map_err(|error| format!("{MANIFEST}: {error}"))?;
    manifest.check().map_err(|error| format!("{MANIFEST}: {error}"))?;
    Ok(manifest)
}

fn extract(zip: &Path, folder: &Path) -> Result<(), String> {
    let file = File::open(zip).map_err(|error| error.to_string())?;
    let mut zip = ZipArchive::new(file).map_err(|error| format!("it is not a zip file: {error}"))?;
    if zip.len() > MAX_FILES {
        return Err("it has too many files".into());
    }
    // Finder adds a folder of its own, and zipping a folder puts everything one level down.
    let names: Vec<_> = zip.file_names().filter_map(Result::ok).filter(|name| !name.starts_with("__MACOSX/")).map(std::borrow::Cow::into_owned).collect();
    let top = names.iter().filter_map(|name| name.strip_suffix(MANIFEST)).min_by_key(|top| top.len()).filter(|top| top.matches('/').count() <= 1);
    let top = top.ok_or_else(|| format!("it has no {MANIFEST}"))?.to_owned();
    let mut left = MAX_BYTES;
    fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(|error| format!("it is damaged: {error}"))?;
        let name = entry.name().map_err(|error| format!("it is damaged: {error}"))?.into_owned();
        let Some(name) = name.strip_prefix(&top).filter(|name| !name.is_empty() && !name.starts_with("__MACOSX/")).map(str::to_owned) else { continue };
        let path = Path::new(&name);
        // Also refuses "..", absolute paths and drive letters.
        if entry.enclosed_name().is_none() || !path.components().all(|part| matches!(part, Component::Normal(_))) {
            return Err(format!("the name {name:?} leads out of the app's folder"));
        }
        if entry.is_symlink() {
            return Err(format!("{name} is a link"));
        }
        let target = folder.join(path);
        if entry.is_dir() {
            fs::create_dir_all(target).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let executable = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0);
        let mut file = fs::OpenOptions::new().create_new(true).write(true).mode(if executable { 0o700 } else { 0o600 }).open(target).map_err(|error| format!("{name}: {error}"))?;
        // Counts what really comes out, not what the zip says.
        let written = std::io::copy(&mut entry.by_ref().take(left + 1), &mut file).map_err(|error| format!("{name}: {error}"))?;
        left = left.checked_sub(written).ok_or("it is too big")?;
        file.flush().map_err(|error| error.to_string())?;
    }
    // Zip files made on Windows do not know which files are programs.
    let manifest = read_manifest(folder)?;
    for command in manifest.daemons.iter().flat_map(|daemon| daemon.run.values()) {
        if let Some(program) = command.first().map(|program| folder.join(program)).filter(|program| program.starts_with(folder) && program.is_file()) {
            let _ = fs::set_permissions(program, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use zip::write::{SimpleFileOptions, ZipWriter};

    pub const EXAMPLE: &str = r#"{"id": "dev.example.lamp", "name": "Lamp", "version": "1.0", "api": 1, "daemons": [{"name": "main", "run": {"any": ["bin/lamp"]}}]}"#;

    pub fn temporary(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rosebush-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    pub fn pack<T: AsRef<[u8]> + ?Sized>(path: &Path, files: &[(&str, &T)]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, contents) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(contents.as_ref()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn installs_and_updates_but_keeps_the_data() {
        let data = temporary("install");
        let folders = Folders::new(&data).unwrap();
        let zip = data.join("lamp.zip");
        // As Finder packs a folder.
        pack(&zip, &[("Lamp/manifest.json", EXAMPLE), ("Lamp/bin/lamp", "#!/bin/sh"), ("Lamp/old", ""), ("__MACOSX/Lamp/._manifest.json", "x")]);
        folders.unpack(&zip).unwrap().install(&folders).unwrap();
        let program = folders.program("dev.example.lamp");
        assert_eq!(fs::metadata(program.join("bin/lamp")).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(folders.list().len(), 1);
        fs::create_dir_all(folders.data("dev.example.lamp")).unwrap();
        fs::write(folders.data("dev.example.lamp").join("kept"), "").unwrap();

        pack(&zip, &[("manifest.json", EXAMPLE.replace("1.0", "1.1").as_str()), ("bin/lamp", "")]);
        folders.unpack(&zip).unwrap().install(&folders).unwrap();
        assert_eq!(folders.list()[0].version, "1.1");
        assert!(!program.join("old").exists() && folders.data("dev.example.lamp").join("kept").exists());

        assert!(folders.resolve("dev.example.lamp", "kept").is_some() && folders.resolve("dev.example.lamp", "bin/lamp").is_some());
        for outside in ["../../apps.json", "/etc/hosts", "missing", "bin"] {
            assert_eq!(folders.resolve("dev.example.lamp", outside), None, "{outside}");
        }
        folders.uninstall("dev.example.lamp").unwrap();
        assert!(folders.list().is_empty() && !folders.data("dev.example.lamp").exists());
        fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn harmful_and_broken_zips_leave_nothing_behind() {
        let data = temporary("harmful");
        let folders = Folders::new(&data).unwrap();
        let zip = data.join("bad.zip");
        let refused = |why: &str| {
            let error = folders.unpack(&zip).err().unwrap_or_else(|| panic!("accepted: {why}"));
            assert_eq!(fs::read_dir(folders.installed()).unwrap().count(), 0, "{why}");
            error
        };
        for name in ["../outside", "/tmp/outside", "a/../../outside"] {
            pack(&zip, &[("manifest.json", EXAMPLE), (name, "x")]);
            refused(name);
            assert!(!data.join("apps/outside").exists());
        }
        pack(&zip, &[("readme", "x")]);
        assert!(refused("no manifest").contains("manifest.json"));
        pack(&zip, &[("manifest.json", &EXAMPLE.replace("dev.example.lamp", "../lamp"))]);
        refused("id that is a path");
        fs::write(&zip, "not a zip").unwrap();
        refused("not a zip");
        let mut writer = ZipWriter::new(File::create(&zip).unwrap());
        writer.start_file("manifest.json", SimpleFileOptions::default()).unwrap();
        writer.write_all(EXAMPLE.as_bytes()).unwrap();
        writer.add_symlink("link", "/etc", SimpleFileOptions::default()).unwrap();
        writer.finish().unwrap();
        refused("link");
        fs::remove_dir_all(data).unwrap();
    }
}
