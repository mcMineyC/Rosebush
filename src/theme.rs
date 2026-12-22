//! Builds a full Material 3 colour scheme from one seed colour.
use crate::{MaterialScheme, MaterialSchemes};
use material_colors::{color::Rgb, scheme::Scheme, theme::ThemeBuilder};
use slint::Color;
use std::str::FromStr;

/// `None` when the seed is not a "#rrggbb" colour.
pub fn schemes_from_seed(seed: &str) -> Option<MaterialSchemes> {
    let theme = ThemeBuilder::with_source(Rgb::from_str(seed).ok()?).build();
    Some(MaterialSchemes { light: convert(&theme.schemes.light), dark: convert(&theme.schemes.dark) })
}

pub fn rgb([red, green, blue]: rosebush_protocol::Rgb) -> Color {
    Color::from_rgb_u8(red, green, blue)
}

fn color(value: Rgb) -> Color {
    Color::from_rgb_u8(value.red, value.green, value.blue)
}

fn convert(scheme: &Scheme) -> MaterialScheme {
    macro_rules! copy {
        ($($ours:ident: $theirs:ident),* $(,)?) => { MaterialScheme { $($ours: color(scheme.$theirs)),* } };
    }
    copy! {
        primary: primary,
        surfaceTint: surface_tint,
        onPrimary: on_primary,
        primaryContainer: primary_container,
        onPrimaryContainer: on_primary_container,
        secondary: secondary,
        onSecondary: on_secondary,
        secondaryContainer: secondary_container,
        onSecondaryContainer: on_secondary_container,
        tertiary: tertiary,
        onTertiary: on_tertiary,
        tertiaryContainer: tertiary_container,
        onTertiaryContainer: on_tertiary_container,
        error: error,
        onError: on_error,
        errorContainer: error_container,
        onErrorContainer: on_error_container,
        background: background,
        onBackground: on_background,
        surface: surface,
        onSurface: on_surface,
        surfaceVariant: surface_variant,
        onSurfaceVariant: on_surface_variant,
        outline: outline,
        outlineVariant: outline_variant,
        shadow: shadow,
        scrim: scrim,
        inverseSurface: inverse_surface,
        inverseOnSurface: inverse_on_surface,
        inversePrimary: inverse_primary,
        primaryFixed: primary_fixed,
        onPrimaryFixed: on_primary_fixed,
        primaryFixedDim: primary_fixed_dim,
        onPrimaryFixedVariant: on_primary_fixed_variant,
        secondaryFixed: secondary_fixed,
        onSecondaryFixed: on_secondary_fixed,
        secondaryFixedDim: secondary_fixed_dim,
        onSecondaryFixedVariant: on_secondary_fixed_variant,
        tertiaryFixed: tertiary_fixed,
        onTertiaryFixed: on_tertiary_fixed,
        tertiaryFixedDim: tertiary_fixed_dim,
        onTertiaryFixedVariant: on_tertiary_fixed_variant,
        surfaceDim: surface_dim,
        surfaceBright: surface_bright,
        surfaceContainerLowest: surface_container_lowest,
        surfaceContainerLow: surface_container_low,
        surfaceContainer: surface_container,
        surfaceContainerHigh: surface_container_high,
        surfaceContainerHighest: surface_container_highest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_generates_distinct_material_surfaces_and_modes() {
        let amber = schemes_from_seed("#d8a85e").unwrap();
        let blue = schemes_from_seed("#4969a8").unwrap();
        assert_ne!(amber.dark.primary, blue.dark.primary);
        assert_ne!(amber.dark.background, blue.dark.background);
        assert_ne!(amber.dark.background, amber.light.background);
        assert!(schemes_from_seed("").is_none());
    }
}
