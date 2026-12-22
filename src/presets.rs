//! The colour presets of a light. Home Assistant calls them favourite colours and keeps them in its entity
//! registry, so its own apps show the same ones. A preset is the part of a `light.turn_on` call that sets
//! the colour, like `{"color_temp_kelvin": 2700}` or `{"hs_color": [300, 70]}`.
use rosebush_protocol::Rgb;
use serde_json::{Value, json};

/// The registry's options for lights, and the list in them.
pub const DOMAIN: &str = "light";
pub const LIST: &str = "favorite_colors";

/// How many white presets a light starts with.
const WHITES: i64 = 4;
const COLOURS: [Rgb; 4] = [[127, 172, 255], [215, 150, 255], [255, 158, 243], [255, 110, 84]];
/// What still counts as the same white, in mireds. Lights round.
const SAME_WHITE: f64 = 6.;
/// The same for colours, as a squared distance.
const SAME_COLOUR: i64 = 1200;

fn modes(state: &Value) -> impl Iterator<Item = &str> {
    state["attributes"]["supported_color_modes"].as_array().into_iter().flatten().filter_map(Value::as_str)
}

pub fn has_temperature(state: &Value) -> bool {
    modes(state).any(|mode| mode == "color_temp")
}

pub fn has_colour(state: &Value) -> bool {
    modes(state).any(|mode| matches!(mode, "hs" | "xy" | "rgb" | "rgbw" | "rgbww"))
}

/// The coldest and warmest white of this light, in kelvin.
pub fn limits(state: &Value) -> (i64, i64) {
    let limit = |name: &str, fallback| state["attributes"][name].as_i64().unwrap_or(fallback);
    (limit("min_color_temp_kelvin", 2700), limit("max_color_temp_kelvin", 6500))
}

/// The presets in these registry options, or the ones that Home Assistant shows until someone changes them.
pub fn list(options: Option<&Value>, state: &Value) -> Vec<Value> {
    if let Some(saved) = options.and_then(|options| options[LIST].as_array()) {
        return saved.clone();
    }
    let whites = |(low, high): (i64, i64)| (0..WHITES).map(move |index| (low as f64 + (high - low) as f64 / (WHITES - 1) as f64 * index as f64).round() as i64);
    let mut presets: Vec<Value> = Vec::new();
    if has_temperature(state) {
        presets.extend(whites(limits(state)).map(|kelvin| json!({"color_temp_kelvin": kelvin})));
    } else if has_colour(state) {
        presets.extend(whites((2000, 6500)).map(|kelvin| json!({"rgb_color": white(kelvin as f64)})));
    }
    if has_colour(state) {
        presets.extend(COLOURS.map(|colour| json!({"rgb_color": colour})));
    }
    presets
}

/// The colour that the light has now, as a preset.
pub fn current(state: &Value) -> Option<Value> {
    let attributes = &state["attributes"];
    let name = match attributes["color_mode"].as_str()? {
        "color_temp" => "color_temp_kelvin",
        "rgbw" => "rgbw_color",
        "rgbww" => "rgbww_color",
        "hs" | "xy" | "rgb" if attributes["hs_color"].is_array() => "hs_color",
        "hs" | "xy" | "rgb" => "rgb_color",
        _ => return None,
    };
    let value = attributes.get(name).filter(|value| !value.is_null())?;
    (state["state"] == "on").then(|| json!({name: value}))
}

/// What the light will report once it has this colour.
pub fn show(state: &mut Value, preset: &Value) {
    for (name, value) in preset.as_object().into_iter().flatten() {
        let mode = if name == "color_temp_kelvin" { "color_temp" } else { name.trim_end_matches("_color") };
        // The other forms of the old colour no longer hold.
        for old in ["hs_color", "rgb_color", "rgbw_color", "rgbww_color", "xy_color", "color_temp_kelvin"] {
            state["attributes"][old] = Value::Null;
        }
        state["attributes"]["rgb_color"] = json!(rgb(preset, state));
        state["attributes"]["color_mode"] = mode.into();
        state["attributes"][name.as_str()] = value.clone();
    }
}

/// Which preset the light shows now.
pub fn selected(presets: &[Value], state: &Value) -> Option<usize> {
    if state["state"] != "on" {
        return None;
    }
    let attributes = &state["attributes"];
    let nearest = |distances: Vec<Option<f64>>, limit: f64| {
        let found = distances.into_iter().enumerate().filter_map(|(index, distance)| Some((index, distance?)));
        found.filter(|(_, distance)| *distance <= limit).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(index, _)| index)
    };
    if attributes["color_mode"] == "color_temp" {
        let mired = |value: &Value| value.as_f64().filter(|kelvin| *kelvin > 0.).map(|kelvin| 1_000_000. / kelvin);
        let now = mired(&attributes["color_temp_kelvin"])?;
        return nearest(presets.iter().map(|preset| Some((mired(&preset["color_temp_kelvin"])? - now).abs())).collect(), SAME_WHITE);
    }
    let now: Rgb = serde_json::from_value(attributes["rgb_color"].clone()).ok()?;
    let distance = |preset: &Value| {
        let other = preset["color_temp_kelvin"].is_null().then(|| rgb(preset, state))?;
        Some(other.iter().zip(now).map(|(a, b)| (i64::from(*a) - i64::from(b)).pow(2)).sum::<i64>() as f64)
    };
    nearest(presets.iter().map(distance).collect(), SAME_COLOUR as f64)
}

/// How to paint a preset. `state` tells which whites the light has.
pub fn rgb(preset: &Value, state: &Value) -> Rgb {
    let numbers = |name: &str| preset[name].as_array().map(|list| list.iter().filter_map(Value::as_f64).collect::<Vec<_>>()).unwrap_or_default();
    if let Some(kelvin) = preset["color_temp_kelvin"].as_f64() {
        return white(kelvin);
    }
    if let [hue, saturation] = numbers("hs_color")[..] {
        return from_hue(hue, saturation);
    }
    if let [red, green, blue] = numbers("rgb_color")[..] {
        return [red, green, blue].map(|part| part as u8);
    }
    if let [red, green, blue, white] = numbers("rgbw_color")[..] {
        return fit([red + white, green + white, blue + white], red.max(green).max(blue).max(white));
    }
    if let [red, green, blue, cold, warm] = numbers("rgbww_color")[..] {
        let (low, high) = limits(state);
        let mired = |kelvin: i64| 1_000_000. / kelvin.max(1) as f64;
        let share = if cold + warm > 0. { warm / (cold + warm) } else { 0.5 };
        let tone = white(1_000_000. / (mired(high) + share * (mired(low) - mired(high))));
        let level = cold.max(warm) / 255.;
        let sum = [red, green, blue].iter().zip(tone).map(|(part, tone)| part + f64::from(tone) * level).collect::<Vec<_>>();
        return fit([sum[0], sum[1], sum[2]], red.max(green).max(blue).max(cold).max(warm));
    }
    [255; 3]
}

/// Scales a colour to this brightest part.
fn fit(colour: [f64; 3], brightest: f64) -> Rgb {
    let most = colour.iter().copied().fold(0., f64::max);
    colour.map(|part| if most > 0. { (part * brightest / most).round() as u8 } else { 0 })
}

/// The colour of a white with this temperature, the way Home Assistant paints it.
fn white(kelvin: f64) -> Rgb {
    let warmth = kelvin / 100.;
    let red = if warmth <= 66. { 255. } else { 329.698727446 * (warmth - 60.).powf(-0.1332047592) };
    let green = if warmth <= 66. { 99.4708025861 * warmth.ln() - 161.1195681661 } else { 288.1221695283 * (warmth - 60.).powf(-0.0755148492) };
    let blue = if warmth >= 66. {
        255.
    } else if warmth <= 19. {
        0.
    } else {
        138.5177312231 * (warmth - 10.).ln() - 305.0447927307
    };
    [red, green, blue].map(|part| part.clamp(0., 255.).round() as u8)
}

/// Hue in degrees and saturation in percent, at full brightness.
fn from_hue(hue: f64, saturation: f64) -> Rgb {
    [5., 3., 1.].map(|offset| {
        let turn = (offset + hue / 60.).rem_euclid(6.);
        (255. * (1. - saturation / 100. * turn.min(4. - turn).clamp(0., 1.))).round() as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lamp(modes: &[&str]) -> Value {
        json!({"state": "on", "attributes": {"supported_color_modes": modes, "min_color_temp_kelvin": 2000, "max_color_temp_kelvin": 6500}})
    }

    #[test]
    fn starts_with_the_presets_of_home_assistant() {
        let both = list(None, &lamp(&["color_temp", "xy"]));
        assert_eq!(both[..5], [2000, 3500, 5000, 6500].map(|kelvin| json!({"color_temp_kelvin": kelvin})).into_iter().chain([json!({"rgb_color": [127, 172, 255]})]).collect::<Vec<_>>());
        assert_eq!(both.len(), 8);
        assert_eq!(list(None, &lamp(&["color_temp"])).len(), 4);
        assert_eq!(list(None, &lamp(&["hs"]))[0], json!({"rgb_color": [255, 137, 14]}));
        assert!(list(None, &lamp(&["brightness"])).is_empty());
        // Someone's own list counts, even an empty one.
        assert!(list(Some(&json!({"favorite_colors": []})), &lamp(&["hs"])).is_empty());
        assert_eq!(list(Some(&json!({"other": 1})), &lamp(&["hs"])).len(), 8);
    }

    #[test]
    fn every_kind_of_preset_has_a_colour() {
        let lamp = lamp(&["rgbww"]);
        let paint = |preset| rgb(&preset, &lamp);
        assert_eq!(paint(json!({"hs_color": [0, 100]})), [255, 0, 0]);
        assert_eq!(paint(json!({"hs_color": [120, 50]})), [128, 255, 128]);
        assert_eq!(paint(json!({"hs_color": [300, 100]})), [255, 0, 255]);
        assert_eq!(paint(json!({"rgb_color": [1, 2, 3]})), [1, 2, 3]);
        assert_eq!(paint(json!({"rgbw_color": [255, 0, 0, 255]})), [255, 128, 128]);
        assert_eq!(paint(json!({"rgbww_color": [0, 0, 0, 0, 255]})), white(2000.));
        assert_eq!(paint(json!({"rgbww_color": [0, 0, 0, 0, 0]})), [0, 0, 0]);
        assert_eq!(paint(json!({"color_temp_kelvin": 6600})), [255, 255, 255]);
        assert_eq!(paint(json!({"unheard_of": 1})), [255, 255, 255]);
    }

    #[test]
    fn finds_the_preset_that_the_light_shows() {
        let mut state = lamp(&["color_temp", "xy"]);
        let presets = list(None, &state);
        for (index, preset) in presets.iter().enumerate() {
            show(&mut state, preset);
            assert_eq!(selected(&presets, &state), Some(index));
        }
        state["attributes"] = json!({"color_mode": "color_temp", "color_temp_kelvin": 3508});
        assert_eq!((selected(&presets, &state), current(&state)), (Some(1), Some(json!({"color_temp_kelvin": 3508}))));
        state["attributes"] = json!({"color_mode": "xy", "rgb_color": [255, 114, 90], "hs_color": [9, 65]});
        assert_eq!((selected(&presets, &state), current(&state)), (Some(7), Some(json!({"hs_color": [9, 65]}))));
        state["attributes"]["rgb_color"] = json!([0, 0, 0]);
        assert_eq!(selected(&presets, &state), None);
        state["state"] = "off".into();
        assert_eq!((selected(&presets, &state), current(&state)), (None, None));
    }
}
