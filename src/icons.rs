//! Icons by the names that Home Assistant uses, drawn from the bundled icon fonts.
use std::collections::HashMap;
use std::sync::LazyLock;

/// One character of an icon font.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Icon {
    pub glyph: char,
    pub font: &'static str,
}

/// What Home Assistant itself shows for an entity without an icon.
pub const FALLBACK: &str = "mdi:bookmark";

type Names = HashMap<&'static str, char>;

static MDI: LazyLock<Names> = LazyLock::new(|| names(include_str!("../assets/icons/mdi.txt")));
static SYMBOLS: LazyLock<Names> = LazyLock::new(|| names(include_str!("../assets/icons/material-symbols.txt")));

fn names(list: &'static str) -> Names {
    let line = |line: &'static str| {
        let (name, code) = line.split_once(' ')?;
        Some((name, char::from_u32(u32::from_str_radix(code, 16).ok()?)?))
    };
    list.lines().filter_map(line).collect()
}

/// Finds "mdi:power-plug", or "m3of:lightbulb" from the Material Symbols integration.
/// That one's rounded and sharp styles are drawn outlined.
pub fn find(name: &str) -> Option<Icon> {
    let (set, name) = name.split_once(':')?;
    let (names, name, font) = match set {
        "mdi" => (&MDI, name.to_owned(), "Material Design Icons"),
        "m3o" | "m3r" | "m3s" => (&SYMBOLS, name.replace('-', "_"), "Material Symbols Outlined"),
        "m3of" | "m3rf" | "m3sf" => (&SYMBOLS, name.replace('-', "_"), "Material Symbols Filled"),
        _ => return None,
    };
    Some(Icon { glyph: *names.get(name.as_str())?, font })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_icons_of_both_sets() {
        assert_eq!(find("mdi:power-plug"), Some(Icon { glyph: '\u{f06a5}', font: "Material Design Icons" }));
        assert_eq!(find("m3of:lightbulb").unwrap().font, "Material Symbols Filled");
        assert!(find(FALLBACK).is_some());
        assert_eq!((find("mdi:no-such-icon"), find("phu:bed"), find("")), (None, None, None));
    }
}
