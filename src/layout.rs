//! Finds a place for every part of an app's view. The result is a flat list, which the window draws as it is.
use crate::AppNode;
use crate::{icons, qr};
use rosebush_protocol::apps::{Kind, Node};
use slint::Image;
use std::sync::LazyLock;

const GAP: f32 = 12.;
const CARD_PADDING: f32 = 20.;
const PILL_HEIGHT: f32 = 44.;
const PILL_GAP: f32 = 8.;
const CODE_SIZE: f32 = 200.;
/// What Roboto needs from one line to the next, for letters of size 1.
const LINE: f32 = 1.172;

/// Where the pictures come from.
pub trait Pictures {
    fn load(&self, path: &str) -> Option<Image>;
}

/// The parts in their places, and the height that they need together.
pub fn arrange(root: &Node, width: f32, height: f32, padding: f32, pictures: &dyn Pictures) -> (Vec<AppNode>, f32) {
    let mut layout = Layout { rows: Vec::new(), pictures };
    let inner = (width - 2. * padding).max(0.);
    let needed = layout.height(root, inner);
    // Views that are too long scroll. All others fill their place.
    layout.place(root, Area { x: padding, y: padding, width: inner, height: needed.max(height - 2. * padding) }, "");
    (layout.rows, needed + 2. * padding)
}

#[derive(Clone, Copy)]
struct Area {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

struct Layout<'a> {
    rows: Vec<AppNode>,
    pictures: &'a dyn Pictures,
}

/// Size, weight and usual colour.
fn type_style(style: &str) -> (f32, i32, &'static str) {
    match style {
        "display" => (56., 500, ""),
        "headline" => (28., 500, ""),
        "title" => (20., 500, ""),
        "label" => (14., 400, "on-surface-variant"),
        _ => (16., 400, ""),
    }
}

fn text_width(text: &str, size: f32, weight: i32) -> f32 {
    static FACES: LazyLock<[ttf_parser::Face<'static>; 2]> = LazyLock::new(|| {
        [400., 500.].map(|weight| {
            let mut face = ttf_parser::Face::parse(include_bytes!("../assets/Roboto.ttf"), 0).expect("Roboto is a font");
            face.set_variation(ttf_parser::Tag::from_bytes(b"wght"), weight);
            face
        })
    });
    let face = &FACES[usize::from(weight >= 500)];
    let advance = |letter| face.glyph_index(letter).and_then(|glyph| face.glyph_hor_advance(glyph)).map_or(f32::from(face.units_per_em()), f32::from);
    text.chars().map(advance).sum::<f32>() * size / f32::from(face.units_per_em())
}

/// How many lines the text takes. Rather one too many than one too few.
fn lines(text: &str, size: f32, weight: i32, width: f32) -> usize {
    let width = (width - 1.).max(1.);
    let space = text_width(" ", size, weight);
    text.split('\n')
        .map(|paragraph| {
            let (mut lines, mut used) = (1, 0.);
            for word in paragraph.split_whitespace() {
                let word = text_width(word, size, weight);
                if used > 0. && used + space + word > width {
                    lines += 1;
                    used = 0.;
                }
                used += if used > 0. { space + word } else { word };
                // A word that is longer than a line is broken.
                while used > width {
                    lines += 1;
                    used -= width;
                }
            }
            lines
        })
        .sum()
}

fn gap(node: &Node) -> f32 {
    node.gap.unwrap_or(GAP).clamp(0., 200.)
}

fn columns(node: &Node) -> usize {
    node.columns.unwrap_or(2).clamp(1, 12)
}

/// Whether it takes the width that is there. The others are as wide as what is in them.
fn stretches(node: &Node) -> bool {
    node.width.is_none() && !matches!(node.kind, Kind::Icon | Kind::Button | Kind::IconButton | Kind::QrCode) && !(node.kind == Kind::Progress && node.style == "circle")
}

/// Its share of the room that is left over in a row.
fn share(node: &Node) -> f32 {
    let usual = match node.kind {
        _ if node.width.is_some() => 0.,
        Kind::Column | Kind::Row | Kind::Grid | Kind::Card | Kind::Spacer | Kind::Slider | Kind::TextField | Kind::Tile | Kind::LevelTile | Kind::ListItem | Kind::Video => 1.,
        Kind::Progress if node.style != "circle" => 1.,
        Kind::Switch if !node.text.is_empty() => 1.,
        _ => 0.,
    };
    node.grow.unwrap_or(usual).max(0.)
}

/// The colour for what stands on this one.
fn on(fill: &str, inherited: &str) -> String {
    match fill {
        "primary" | "secondary" | "tertiary" | "error" | "primary-container" | "secondary-container" | "tertiary-container" | "error-container" => format!("on-{fill}"),
        "" => inherited.to_owned(),
        _ => String::new(),
    }
}

impl Layout<'_> {
    fn width(&self, node: &Node, available: f32) -> f32 {
        if let Some(width) = node.width {
            return width.clamp(0., available);
        }
        let of_children = || node.children.iter().map(|child| self.width(child, available));
        let natural = match node.kind {
            Kind::Column => of_children().fold(0., f32::max),
            Kind::Card => of_children().fold(0., f32::max) + 2. * CARD_PADDING,
            Kind::Row => of_children().sum::<f32>() + gap(node) * node.children.len().saturating_sub(1) as f32,
            Kind::Grid => (of_children().fold(0., f32::max) + gap(node)) * columns(node) as f32 - gap(node),
            Kind::Spacer => 0.,
            Kind::Divider => 1.,
            Kind::Text => {
                let (size, weight, _) = type_style(&node.style);
                // Rounded up, or the last word would wrap.
                node.text.split('\n').map(|line| text_width(line, size, weight)).fold(0., f32::max).ceil() + 2.
            }
            Kind::Icon => 24.,
            Kind::Image => self.picture_width(node),
            Kind::Video => node.height.map_or(320., |height| height * 16. / 9.),
            Kind::QrCode => node.height.unwrap_or(CODE_SIZE),
            Kind::Button => (text_width(&node.text, 16., 500) + if node.icon.is_empty() { 48. } else { 76. }).ceil(),
            Kind::IconButton => 48.,
            Kind::Switch if node.text.is_empty() => 52.,
            Kind::Choice => node.options.iter().map(|option| pill_width(option) + PILL_GAP).sum::<f32>() - PILL_GAP,
            Kind::Progress if node.style == "circle" => 48.,
            Kind::Switch | Kind::Slider | Kind::TextField | Kind::Tile | Kind::LevelTile | Kind::ListItem | Kind::Progress => 200.,
        };
        natural.clamp(0., available)
    }

    fn picture_width(&self, node: &Node) -> f32 {
        let height = node.height.unwrap_or(160.);
        self.pictures.load(&node.src).map(|picture| picture.size()).filter(|size| size.height > 0).map_or(height, |size| height * size.width as f32 / size.height as f32)
    }

    fn height(&self, node: &Node, width: f32) -> f32 {
        if let Some(height) = node.height {
            return height.clamp(0., 4000.);
        }
        match node.kind {
            Kind::Column => self.column_height(node, width),
            Kind::Card => self.column_height(node, width - 2. * CARD_PADDING) + 2. * CARD_PADDING,
            Kind::Row => {
                let widths = self.row_widths(node, width);
                node.children.iter().zip(widths).map(|(child, width)| self.height(child, width)).fold(0., f32::max)
            }
            Kind::Grid => self.grid_heights(node, width).iter().map(|height| height + gap(node)).sum::<f32>() - if node.children.is_empty() { 0. } else { gap(node) },
            Kind::Spacer => 0.,
            Kind::Divider => 1.,
            Kind::Text => {
                let (size, weight, _) = type_style(&node.style);
                (lines(&node.text, size, weight, width) as f32 * size * LINE).ceil() + 1.
            }
            Kind::Icon => width,
            Kind::Image => 160.,
            Kind::Video => width * 9. / 16.,
            // It is square.
            Kind::QrCode => width,
            Kind::Button | Kind::IconButton => 48.,
            Kind::Switch if node.text.is_empty() => 32.,
            Kind::Switch => 52.,
            Kind::Slider => 44.,
            Kind::TextField => 56.,
            Kind::Choice => pills(node, width).last().map_or(0., |(_, y, _)| y + PILL_HEIGHT),
            Kind::Tile | Kind::LevelTile => 96.,
            Kind::ListItem => if node.detail.is_empty() { 56. } else { 72. },
            Kind::Progress => if node.style == "circle" { width } else { 4. },
        }
    }

    fn child_width(&self, node: &Node, child: &Node, width: f32) -> f32 {
        if stretches(child) && (node.align.is_empty() || child.kind == Kind::Text) { width } else { self.width(child, width) }
    }

    /// In a column. A video that grows can also be flatter than usual, or it would not fit below anything else.
    fn height_in_column(&self, child: &Node, width: f32) -> f32 {
        if child.kind == Kind::Video && child.height.is_none() && child.grow.is_some_and(|grow| grow > 0.) { 160. } else { self.height(child, width) }
    }

    fn column_height(&self, node: &Node, width: f32) -> f32 {
        let children = node.children.iter().map(|child| self.height_in_column(child, self.child_width(node, child, width)));
        children.sum::<f32>() + gap(node) * node.children.len().saturating_sub(1) as f32
    }

    fn row_widths(&self, node: &Node, width: f32) -> Vec<f32> {
        let room = (width - gap(node) * node.children.len().saturating_sub(1) as f32).max(0.);
        let shares: Vec<_> = node.children.iter().map(share).collect();
        let total: f32 = shares.iter().sum();
        let mut widths: Vec<_> = node.children.iter().zip(&shares).map(|(child, share)| if *share > 0. { 0. } else { self.width(child, room) }).collect();
        let used: f32 = widths.iter().sum();
        // Long texts give way to everything else.
        let texts: f32 = node.children.iter().zip(&widths).filter(|(child, _)| child.kind == Kind::Text).map(|(_, width)| width).sum();
        if used > room && texts > 0. {
            let factor = ((texts - (used - room)) / texts).max(0.);
            node.children.iter().zip(&mut widths).filter(|(child, _)| child.kind == Kind::Text).for_each(|(_, width)| *width *= factor);
        }
        let left = (room - widths.iter().sum::<f32>()).max(0.);
        if total > 0. {
            widths.iter_mut().zip(&shares).filter(|(_, share)| **share > 0.).for_each(|(width, share)| *width = left * share / total);
        }
        widths
    }

    fn grid_heights(&self, node: &Node, width: f32) -> Vec<f32> {
        let count = columns(node);
        let cell = (width - gap(node) * (count - 1) as f32) / count as f32;
        node.children.chunks(count).map(|row| row.iter().map(|child| self.height(child, cell)).fold(0., f32::max)).collect()
    }

    fn place(&mut self, node: &Node, area: Area, color: &str) {
        let color = if node.color.is_empty() { color.to_owned() } else { node.color.clone() };
        match node.kind {
            Kind::Column => self.place_column(node, area, &color),
            Kind::Card => {
                let fill = if node.color.is_empty() { "surface-container-high" } else { &node.color };
                self.rows.push(AppNode { kind: "box".into(), id: node.id.as_str().into(), fill: fill.into(), enabled: !node.disabled, ..at(area) });
                let inner = Area { x: area.x + CARD_PADDING, y: area.y + CARD_PADDING, width: (area.width - 2. * CARD_PADDING).max(0.), height: (area.height - 2. * CARD_PADDING).max(0.) };
                self.place_column(node, inner, &on(fill, ""));
            }
            Kind::Row => {
                let mut x = area.x;
                let widths = self.row_widths(node, area.width);
                let used = widths.iter().sum::<f32>() + gap(node) * widths.len().saturating_sub(1) as f32;
                x += shift(&node.align, area.width - used);
                for (child, width) in node.children.iter().zip(widths) {
                    let tall = matches!(child.kind, Kind::Column | Kind::Card | Kind::Grid | Kind::Tile | Kind::LevelTile | Kind::Divider | Kind::Spacer) && child.height.is_none();
                    let height = if tall { area.height } else { self.height(child, width).min(area.height) };
                    self.place(child, Area { x, y: area.y + (area.height - height) / 2., width, height }, &color);
                    x += width + gap(node);
                }
            }
            Kind::Grid => {
                let count = columns(node);
                let heights = self.grid_heights(node, area.width);
                let needed = heights.iter().sum::<f32>() + gap(node) * heights.len().saturating_sub(1) as f32;
                let more = (area.height - needed).max(0.) / heights.len().max(1) as f32;
                let width = (area.width - gap(node) * (count - 1) as f32) / count as f32;
                let mut y = area.y;
                for (row, height) in node.children.chunks(count).zip(heights) {
                    for (index, child) in row.iter().enumerate() {
                        self.place(child, Area { x: area.x + index as f32 * (width + gap(node)), y, width, height: height + more }, &color);
                    }
                    y += height + more + gap(node);
                }
            }
            Kind::Spacer => {}
            Kind::Choice => {
                for (option, (x, y, width)) in node.options.iter().zip(pills(node, area.width)) {
                    let place = Area { x: area.x + x, y: area.y + y, width, height: PILL_HEIGHT };
                    self.rows.push(AppNode { kind: "pill".into(), id: node.id.as_str().into(), text: option.into(), on: *option == node.text, enabled: !node.disabled, ..at(place) });
                }
            }
            _ => self.place_part(node, area, &color),
        }
    }

    fn place_column(&mut self, node: &Node, area: Area, color: &str) {
        let needed = self.column_height(node, area.width);
        let more = (area.height - needed).max(0.);
        let share = |child: &Node| child.grow.unwrap_or(if child.kind == Kind::Spacer && child.height.is_none() { 1. } else { 0. }).max(0.);
        let shares: f32 = node.children.iter().map(share).sum();
        let mut y = area.y;
        for child in &node.children {
            let width = self.child_width(node, child, area.width);
            let height = self.height_in_column(child, width) + if shares > 0. { more * share(child) / shares } else { 0. };
            let mut place = Area { x: area.x + shift(&node.align, area.width - width), y, width, height };
            if child.kind == Kind::Divider {
                place.height = 1.;
            }
            if child.kind == Kind::Text && child.align.is_empty() && !node.align.is_empty() {
                let aligned = Node { align: node.align.clone(), ..child.clone() };
                self.place(&aligned, place, color);
            } else {
                self.place(child, place, color);
            }
            y += height + gap(node);
        }
    }

    /// Everything that is drawn as one part.
    fn place_part(&mut self, node: &Node, area: Area, color: &str) {
        let kind = match node.kind {
            Kind::Divider => "divider",
            Kind::Text => "text",
            Kind::Icon => "glyph",
            Kind::Image | Kind::QrCode => "image",
            Kind::Button => "button",
            Kind::IconButton => "icon-button",
            Kind::Switch => "switch",
            Kind::Slider => "slider",
            Kind::TextField => "text-field",
            Kind::Tile => "tile",
            Kind::LevelTile => "level-tile",
            Kind::ListItem => "list-item",
            Kind::Video => "video",
            Kind::Progress if node.style == "circle" => "circle",
            _ => "progress",
        };
        let icon = Some(node.icon.as_str()).filter(|icon| !icon.is_empty()).and_then(|icon| icons::find(icon).or_else(|| icons::find(icons::FALLBACK)));
        let (size, weight, usual) = type_style(&node.style);
        let filled = matches!(node.kind, Kind::Button | Kind::IconButton | Kind::Tile | Kind::ListItem) && !matches!(node.style.as_str(), "outlined" | "text");
        let (fill, color) = match (filled, node.color.as_str()) {
            (true, "") => ("", String::new()),
            (true, fill) => (fill, on(fill, "")),
            // The accents of these are part of their looks.
            (false, "") if matches!(node.kind, Kind::Button | Kind::IconButton) => ("", String::new()),
            (false, "") if color.is_empty() => ("", usual.to_owned()),
            _ => ("", color.to_owned()),
        };
        let (minimum, maximum) = match (node.min.unwrap_or(0.), node.max.unwrap_or(100.)) {
            (low, high) if high > low => (low, high),
            (low, _) => (low, low + 1.),
        };
        let password = node.kind == Kind::TextField && node.style == "password";
        self.rows.push(AppNode {
            kind: kind.into(),
            id: node.id.as_str().into(),
            text: if password { "•".repeat(node.text.chars().count()).into() } else { node.text.as_str().into() },
            detail: node.detail.as_str().into(),
            glyph: icon.map(|icon| icon.glyph.to_string()).unwrap_or_default().into(),
            glyph_font: icon.map_or("", |icon| icon.font).into(),
            picture: match node.kind {
                Kind::Image => self.pictures.load(&node.src),
                Kind::QrCode => qr::code(&node.text),
                _ => None,
            }
            .unwrap_or_default(),
            // An icon alone needs no strong colour.
            style: match node.kind {
                Kind::IconButton if node.style.is_empty() => "tonal",
                Kind::QrCode => "code",
                _ => &node.style,
            }
            .into(),
            align: node.align.as_str().into(),
            fill: fill.into(),
            color: color.into(),
            size,
            weight,
            value: node.value.map_or(if node.kind == Kind::Progress { -1. } else { minimum }, |value| if node.kind == Kind::Progress { value.clamp(0., 100.) / 100. } else { value.clamp(minimum, maximum) }),
            minimum,
            maximum,
            // A level that is given counts, unless it is nothing.
            on: node.on,
            enabled: !node.disabled,
            ..at(area)
        });
    }
}

fn at(area: Area) -> AppNode {
    AppNode { x: area.x, y: area.y, width: area.width, height: area.height, enabled: true, ..Default::default() }
}

fn shift(align: &str, left: f32) -> f32 {
    match align {
        "center" => left.max(0.) / 2.,
        "end" => left.max(0.),
        _ => 0.,
    }
}

fn pill_width(option: &str) -> f32 {
    (text_width(option, 16., 500) + 36.).ceil().max(64.)
}

/// Left edge, top and width of every option.
fn pills(node: &Node, width: f32) -> Vec<(f32, f32, f32)> {
    let (mut x, mut y) = (0., 0.);
    let mut places = Vec::new();
    for option in &node.options {
        let own = pill_width(option).min(width);
        if x > 0. && x + own > width {
            (x, y) = (0., y + PILL_HEIGHT + PILL_GAP);
        }
        places.push((x, y, own));
        x += own + PILL_GAP;
    }
    places
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    struct None;
    impl Pictures for None {
        fn load(&self, _: &str) -> Option<Image> {
            Option::None
        }
    }

    fn place(root: Value, width: f32, height: f32) -> (Vec<AppNode>, f32) {
        arrange(&serde_json::from_value(root).unwrap(), width, height, 0., &None)
    }

    fn areas(rows: &[AppNode]) -> Vec<(f32, f32, f32, f32)> {
        rows.iter().map(|row| (row.x, row.y, row.width, row.height)).collect()
    }

    #[test]
    fn columns_stack_and_share_what_is_left() {
        let (rows, height) = place(json!({"gap": 10, "children": [{"type": "tile"}, {"type": "slider", "grow": 1}, {"type": "text-field"}]}), 300., 400.);
        assert_eq!(areas(&rows), [(0., 0., 300., 96.), (0., 106., 300., 228.), (0., 344., 300., 56.)]);
        assert_eq!(height, 96. + 44. + 56. + 20.);
    }

    #[test]
    fn rows_leave_the_rest_to_those_that_grow() {
        let (rows, _) = place(json!({"type": "row", "gap": 10, "children": [{"type": "icon-button"}, {"type": "slider"}, {"type": "switch"}]}), 300., 48.);
        assert_eq!(areas(&rows), [(0., 0., 48., 48.), (58., 2., 180., 44.), (248., 8., 52., 32.)]);
    }

    #[test]
    fn long_texts_wrap_and_make_room() {
        let text = "A sentence that needs more than a single line in this narrow place";
        let (rows, _) = place(json!({"type": "row", "children": [{"type": "text", "text": text}, {"type": "icon-button"}]}), 200., 0.);
        assert_eq!((rows[0].width, rows[1].x), (140., 152.));
        assert!(rows[0].height > 60., "{}", rows[0].height);
        assert_eq!(lines("one\ntwo", 16., 400, 200.), 2);
        assert!((text_width("Rosebush", 16., 400) - 66.).abs() < 6., "{}", text_width("Rosebush", 16., 400));
    }

    #[test]
    fn grids_and_cards_hold_their_children() {
        let (rows, height) = place(json!({"type": "card", "color": "primary-container", "children": [{"type": "grid", "columns": 2, "gap": 10, "children": [{"type": "tile"}, {"type": "tile"}, {"type": "text", "text": "x"}]}]}), 250., 0.);
        assert_eq!(areas(&rows)[..3], [(0., 0., 250., height), (20., 20., 100., 96.), (130., 20., 100., 96.)]);
        assert_eq!((rows[0].fill.as_str(), rows[3].color.as_str()), ("primary-container", "on-primary-container"));
    }

    #[test]
    fn choices_become_one_part_for_each_option() {
        let (rows, height) = place(json!({"type": "choice", "id": "mode", "text": "Eco", "options": ["Eco", "Comfort", "Away for long"]}), 200., 0.);
        assert_eq!(rows.iter().map(|row| (row.id.as_str(), row.on)).collect::<Vec<_>>(), [("mode", true), ("mode", false), ("mode", false)]);
        assert!(rows[2].y > rows[0].y && height == rows[2].y + PILL_HEIGHT);
    }

    #[test]
    fn codes_are_square() {
        let (rows, height) = place(json!({"align": "center", "children": [{"type": "qr-code", "text": "http://a/"}, {"type": "qr-code", "text": "", "width": 100}]}), 300., 0.);
        assert_eq!(areas(&rows), [(50., 0., 200., 200.), (100., 212., 100., 100.)]);
        assert_eq!(height, 312.);
        assert!(rows[0].picture.size().width >= 29 && rows[1].picture.size().width == 0);
    }

    #[test]
    fn videos_are_wide_and_fit_below_other_parts() {
        let (rows, height) = place(json!({"type": "video", "id": "a"}), 320., 0.);
        assert_eq!((areas(&rows)[0], height), ((0., 0., 320., 180.), 180.));
        let (rows, height) = place(json!({"children": [{"type": "divider", "height": 28}, {"type": "video", "id": "a", "grow": 1}]}), 800., 400.);
        assert_eq!((areas(&rows)[1], height), ((0., 40., 800., 360.), 200.), "it needs less than it gets");
    }

    #[test]
    fn strange_numbers_do_no_harm() {
        let (rows, _) = place(json!({"type": "row", "gap": -5, "children": [{"type": "slider", "min": 5, "max": 5, "value": 900}, {"type": "text", "width": 9999, "text": ""}, {"type": "grid", "columns": 0, "children": [{}]}]}), 100., 0.);
        assert_eq!((rows[0].minimum, rows[0].maximum, rows[0].value), (5., 6., 6.));
        assert!(rows.iter().all(|row| row.width >= 0. && row.height >= 0.));
    }
}
