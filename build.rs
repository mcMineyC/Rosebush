use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    slint_build::compile(".").unwrap();
    pack_toolkit();
}

/// Puts the Slint files that apps can import into the program, because it is all that a Raspberry Pi gets.
fn pack_toolkit() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let mut files = Vec::new();
    for place in ["material-1.1.0/material.slint", "material-1.1.0/LICENSE.md", "material-1.1.0/ui", "ui/toolkit.slint", "ui/theme.slint", "ui/icons.slint", "ui/tiles.slint", "ui/icons"] {
        println!("cargo::rerun-if-changed={place}");
        collect(&root.join(place), &mut files);
    }
    files.sort();
    let list: String = files.iter().map(|file| format!("({:?}, include_bytes!({file:?})),\n", file.strip_prefix(&root).unwrap())).collect();
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("toolkit.rs"), format!("&[{list}]")).unwrap();
}

fn collect(place: &Path, files: &mut Vec<PathBuf>) {
    if place.is_dir() {
        fs::read_dir(place).unwrap().for_each(|entry| collect(&entry.unwrap().path(), files));
    } else {
        files.push(place.to_owned());
    }
}
