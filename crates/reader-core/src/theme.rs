//! Material You (MD3) theme tokens: light / dark palettes generated
//! from a single seed color, single source of truth for firmware
//! (RGB565) and sim (RGB888) drawing.
//!
//! Seed: tomato red `#D8432F` (HCT H28.1/C76/T50.5), MD3 Vibrant
//! variant, contrast level 0.0.  Tonal palettes: primary H28.1,
//! secondary H46.1/C24, tertiary H63.1/C32, neutral H28.1/C10,
//! neutral-variant H28.1/C12, error H25.0/C84.  Role tones follow
//! the MD3 baseline mapping (light primary=P40, container=P90,
//! surface=N98, container-low=N96 ...; dark primary=P80,
//! container=P30, surface=N6 ...).  Values were generated with the
//! Apache-2.0 `material-color-utilities` HCT implementation; only
//! the resulting color numbers are used here, no code was copied.
//!
//! Dynamic color is baked in statically: one seed, two schemes.
//! Tonal layering (surface -> surfaceContainerLow -> Container ->
//! High -> Highest, primaryContainer for selection) provides the
//! depth transitions; there is deliberately no animation (power
//! and refresh area on the panel).
//!
//! Note: primary and error are near-identical hues (tomato seed
//! H28 vs error H25).  Error states must also use text/icon and
//! `error_container` fills, never color alone.
//!
//! Legacy field names (`bg`/`ink`/`accent`/...) are kept as aliases
//! of the MD3 roles so existing screens keep compiling; new code
//! should use the MD3 role names.  `surface` (legacy card surface)
//! maps to `surface_container_low`; the MD3 `surface` role itself
//! is `md_surface` (== `background` in this scheme).

/// Corner radii (px), MD3 shape scale adapted to 320x480.
/// Geometry/hit areas are unchanged; radii only cut corners.
pub mod radius {
    /// Cards, list-row highlight, banners, input boxes.
    pub const CARD: i32 = 16;
    /// Home-screen app tiles (104x104).
    pub const TILE: i32 = 24;
    /// Buttons 40px tall: pill.
    pub const BUTTON: i32 = 20;
    /// Number/PIN keys 64x44.
    pub const KEY: i32 = 14;
    /// English/pinyin keyboard keys (36px tall, narrow).
    pub const KB_KEY: i32 = 10;
    /// Chips/tags (pill via clamp to h/2).
    pub const CHIP: i32 = 999;
    /// Bottom-nav selected indicator pill.
    pub const NAV_INDICATOR: i32 = 16;
}

/// One palette. All fields `0x00RRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub bg: u32,
    pub surface: u32,
    pub ink: u32,
    pub muted: u32,
    pub border: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub highlight: u32,
    pub nav_bg: u32,
    pub primary: u32,
    pub on_primary: u32,
    pub primary_container: u32,
    pub on_primary_container: u32,
    pub secondary: u32,
    pub on_secondary: u32,
    pub secondary_container: u32,
    pub on_secondary_container: u32,
    pub tertiary: u32,
    pub on_tertiary: u32,
    pub tertiary_container: u32,
    pub on_tertiary_container: u32,
    pub error: u32,
    pub on_error: u32,
    pub error_container: u32,
    pub on_error_container: u32,
    pub background: u32,
    pub on_background: u32,
    pub md_surface: u32,
    pub on_surface: u32,
    pub surface_variant: u32,
    pub on_surface_variant: u32,
    pub surface_container_lowest: u32,
    pub surface_container_low: u32,
    pub surface_container: u32,
    pub surface_container_high: u32,
    pub surface_container_highest: u32,
    pub outline: u32,
    pub outline_variant: u32,
    pub inverse_surface: u32,
    pub inverse_on_surface: u32,
    pub inverse_primary: u32,
}

/// Light scheme (seed #D8432F, Vibrant).
pub const LIGHT: Theme = Theme {
    bg: 0xFFF8F6,
    surface: 0xFFF0EE,
    ink: 0x271815,
    muted: 0x58413D,
    border: 0xDFBFBA,
    accent: 0xBE0C00,
    on_accent: 0xFFFFFF,
    highlight: 0xFFDAD4,
    nav_bg: 0xFFE9E5,
    primary: 0xBE0C00,
    on_primary: 0xFFFFFF,
    primary_container: 0xFFDAD4,
    on_primary_container: 0x920700,
    secondary: 0x80543D,
    on_secondary: 0xFFFFFF,
    secondary_container: 0xFFDBCB,
    on_secondary_container: 0x653D27,
    tertiary: 0x835423,
    on_tertiary: 0xFFFFFF,
    tertiary_container: 0xFFDCBF,
    on_tertiary_container: 0x673D0D,
    error: 0xBA1A1A,
    on_error: 0xFFFFFF,
    error_container: 0xFFDAD6,
    on_error_container: 0x93000A,
    background: 0xFFF8F6,
    on_background: 0x271815,
    md_surface: 0xFFF8F6,
    on_surface: 0x271815,
    surface_variant: 0xFDDBD5,
    on_surface_variant: 0x58413D,
    surface_container_lowest: 0xFFFFFF,
    surface_container_low: 0xFFF0EE,
    surface_container: 0xFFE9E5,
    surface_container_high: 0xFFE2DD,
    surface_container_highest: 0xF9DCD7,
    outline: 0x8C716C,
    outline_variant: 0xDFBFBA,
    inverse_surface: 0x3D2C29,
    inverse_on_surface: 0xFFEDEA,
    inverse_primary: 0xFFB4A7,
};

/// Dark scheme (seed #D8432F, Vibrant).
pub const DARK: Theme = Theme {
    bg: 0x1E100D,
    surface: 0x271815,
    ink: 0xF9DCD7,
    muted: 0xDFBFBA,
    border: 0x58413D,
    accent: 0xFFB4A7,
    on_accent: 0x670300,
    highlight: 0x920700,
    nav_bg: 0x2B1C19,
    primary: 0xFFB4A7,
    on_primary: 0x670300,
    primary_container: 0x920700,
    on_primary_container: 0xFFDAD4,
    secondary: 0xF4BA9D,
    on_secondary: 0x4B2713,
    secondary_container: 0x653D27,
    on_secondary_container: 0xFFDBCB,
    tertiary: 0xF8BA7F,
    on_tertiary: 0x4A2800,
    tertiary_container: 0x673D0D,
    on_tertiary_container: 0xFFDCBF,
    error: 0xFFB4AB,
    on_error: 0x690005,
    error_container: 0x93000A,
    on_error_container: 0xFFDAD6,
    background: 0x1E100D,
    on_background: 0xF9DCD7,
    md_surface: 0x1E100D,
    on_surface: 0xF9DCD7,
    surface_variant: 0x58413D,
    on_surface_variant: 0xDFBFBA,
    surface_container_lowest: 0x180B08,
    surface_container_low: 0x271815,
    surface_container: 0x2B1C19,
    surface_container_high: 0x372623,
    surface_container_highest: 0x42312D,
    outline: 0xA78A85,
    outline_variant: 0x58413D,
    inverse_surface: 0xF9DCD7,
    inverse_on_surface: 0x3D2C29,
    inverse_primary: 0xBE0C00,
};

impl Theme {
    /// Palette for the persisted dark-mode flag (default light).
    pub const fn from_dark_mode(dark_mode: bool) -> Self {
        if dark_mode {
            DARK
        } else {
            LIGHT
        }
    }

    /// Convert `0x00RRGGBB` to RGB565 for the panel.
    pub const fn rgb565(color: u32) -> u16 {
        let r = ((color >> 16) & 0xFF) as u16;
        let g = ((color >> 8) & 0xFF) as u16;
        let b = (color & 0xFF) as u16;
        ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)
    }

    pub const fn bg565(&self) -> u16 {
        Self::rgb565(self.bg)
    }
    pub const fn surface565(&self) -> u16 {
        Self::rgb565(self.surface)
    }
    pub const fn ink565(&self) -> u16 {
        Self::rgb565(self.ink)
    }
    pub const fn muted565(&self) -> u16 {
        Self::rgb565(self.muted)
    }
    pub const fn border565(&self) -> u16 {
        Self::rgb565(self.border)
    }
    pub const fn accent565(&self) -> u16 {
        Self::rgb565(self.accent)
    }
    pub const fn on_accent565(&self) -> u16 {
        Self::rgb565(self.on_accent)
    }
    pub const fn highlight565(&self) -> u16 {
        Self::rgb565(self.highlight)
    }
    pub const fn nav_bg565(&self) -> u16 {
        Self::rgb565(self.nav_bg)
    }
    pub const fn primary565(&self) -> u16 {
        Self::rgb565(self.primary)
    }
    pub const fn on_primary565(&self) -> u16 {
        Self::rgb565(self.on_primary)
    }
    pub const fn primary_container565(&self) -> u16 {
        Self::rgb565(self.primary_container)
    }
    pub const fn on_primary_container565(&self) -> u16 {
        Self::rgb565(self.on_primary_container)
    }
    pub const fn secondary565(&self) -> u16 {
        Self::rgb565(self.secondary)
    }
    pub const fn on_secondary565(&self) -> u16 {
        Self::rgb565(self.on_secondary)
    }
    pub const fn secondary_container565(&self) -> u16 {
        Self::rgb565(self.secondary_container)
    }
    pub const fn on_secondary_container565(&self) -> u16 {
        Self::rgb565(self.on_secondary_container)
    }
    pub const fn tertiary565(&self) -> u16 {
        Self::rgb565(self.tertiary)
    }
    pub const fn on_tertiary565(&self) -> u16 {
        Self::rgb565(self.on_tertiary)
    }
    pub const fn tertiary_container565(&self) -> u16 {
        Self::rgb565(self.tertiary_container)
    }
    pub const fn on_tertiary_container565(&self) -> u16 {
        Self::rgb565(self.on_tertiary_container)
    }
    pub const fn error565(&self) -> u16 {
        Self::rgb565(self.error)
    }
    pub const fn on_error565(&self) -> u16 {
        Self::rgb565(self.on_error)
    }
    pub const fn error_container565(&self) -> u16 {
        Self::rgb565(self.error_container)
    }
    pub const fn on_error_container565(&self) -> u16 {
        Self::rgb565(self.on_error_container)
    }
    pub const fn background565(&self) -> u16 {
        Self::rgb565(self.background)
    }
    pub const fn on_background565(&self) -> u16 {
        Self::rgb565(self.on_background)
    }
    pub const fn md_surface565(&self) -> u16 {
        Self::rgb565(self.md_surface)
    }
    pub const fn on_surface565(&self) -> u16 {
        Self::rgb565(self.on_surface)
    }
    pub const fn surface_variant565(&self) -> u16 {
        Self::rgb565(self.surface_variant)
    }
    pub const fn on_surface_variant565(&self) -> u16 {
        Self::rgb565(self.on_surface_variant)
    }
    pub const fn surface_container_lowest565(&self) -> u16 {
        Self::rgb565(self.surface_container_lowest)
    }
    pub const fn surface_container_low565(&self) -> u16 {
        Self::rgb565(self.surface_container_low)
    }
    pub const fn surface_container565(&self) -> u16 {
        Self::rgb565(self.surface_container)
    }
    pub const fn surface_container_high565(&self) -> u16 {
        Self::rgb565(self.surface_container_high)
    }
    pub const fn surface_container_highest565(&self) -> u16 {
        Self::rgb565(self.surface_container_highest)
    }
    pub const fn outline565(&self) -> u16 {
        Self::rgb565(self.outline)
    }
    pub const fn outline_variant565(&self) -> u16 {
        Self::rgb565(self.outline_variant)
    }
    pub const fn inverse_surface565(&self) -> u16 {
        Self::rgb565(self.inverse_surface)
    }
    pub const fn inverse_on_surface565(&self) -> u16 {
        Self::rgb565(self.inverse_on_surface)
    }
    pub const fn inverse_primary565(&self) -> u16 {
        Self::rgb565(self.inverse_primary)
    }

    /// Notice/failure banner: MD3 inverse surface pairing.
    pub const fn banner_bg(&self) -> u32 {
        self.inverse_surface
    }
    pub const fn banner_fg(&self) -> u32 {
        self.inverse_on_surface
    }
    pub const fn banner_bg565(&self) -> u16 {
        Self::rgb565(self.banner_bg())
    }
    pub const fn banner_fg565(&self) -> u16 {
        Self::rgb565(self.banner_fg())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: u32) -> f64 {
        fn channel(v: u32) -> f64 {
            let v = v as f64 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel((color >> 16) & 0xFF)
            + 0.7152 * channel((color >> 8) & 0xFF)
            + 0.0722 * channel(color & 0xFF)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (hi, lo) = {
            let (x, y) = (luminance(a), luminance(b));
            if x >= y {
                (x, y)
            } else {
                (y, x)
            }
        };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn md3_role_pairings_meet_wcag_aa() {
        for t in [LIGHT, DARK] {
            // Text pairings: AA 4.5 minimum (generated scheme
            // measures >= 5.49 on all of these).
            assert!(contrast(t.on_primary, t.primary) >= 4.5);
            assert!(contrast(t.on_primary_container, t.primary_container) >= 4.5);
            assert!(contrast(t.on_secondary_container, t.secondary_container) >= 4.5);
            assert!(contrast(t.on_tertiary_container, t.tertiary_container) >= 4.5);
            assert!(contrast(t.on_error_container, t.error_container) >= 4.5);
            assert!(contrast(t.on_surface, t.md_surface) >= 7.0);
            assert!(contrast(t.on_surface_variant, t.surface_variant) >= 4.5);
            assert!(contrast(t.on_surface, t.surface_container_highest) >= 7.0);
            assert!(contrast(t.banner_fg(), t.banner_bg()) >= 7.0);
            // Legacy aliases stay readable where screens use them.
            assert!(contrast(t.ink, t.bg) >= 7.0);
            assert!(contrast(t.muted, t.bg) >= 4.5);
            assert!(contrast(t.border, t.bg) >= 1.3);
            assert!(contrast(t.surface, t.bg) >= 1.03);
        }
    }

    #[test]
    fn tonal_layers_are_ordered() {
        // Light: containers get darker as elevation rises.
        assert!(luminance(LIGHT.surface_container_lowest) > luminance(LIGHT.surface_container_low));
        assert!(luminance(LIGHT.surface_container_low) > luminance(LIGHT.surface_container));
        assert!(luminance(LIGHT.surface_container) > luminance(LIGHT.surface_container_high));
        assert!(
            luminance(LIGHT.surface_container_high) > luminance(LIGHT.surface_container_highest)
        );
        // Dark: containers get lighter as elevation rises.
        assert!(luminance(DARK.surface_container_lowest) < luminance(DARK.surface_container_low));
        assert!(luminance(DARK.surface_container_low) < luminance(DARK.surface_container));
        assert!(luminance(DARK.surface_container) < luminance(DARK.surface_container_high));
        assert!(luminance(DARK.surface_container_high) < luminance(DARK.surface_container_highest));
    }

    #[test]
    fn dark_is_actually_dark_and_light_is_light() {
        assert!(luminance(DARK.bg) < 0.02);
        assert!(luminance(LIGHT.bg) > 0.8);
        assert_eq!(Theme::from_dark_mode(false), LIGHT);
        assert_eq!(Theme::from_dark_mode(true), DARK);
    }

    #[test]
    fn rgb565_conversion() {
        assert_eq!(Theme::rgb565(0xFFFFFF), 0xFFFF);
        assert_eq!(Theme::rgb565(0x000000), 0x0000);
        assert_eq!(Theme::rgb565(0xFF0000), 0xF800);
        assert_eq!(LIGHT.bg565(), Theme::rgb565(LIGHT.bg));
        assert_eq!(LIGHT.primary565(), Theme::rgb565(0xBE0C00));
    }
}
