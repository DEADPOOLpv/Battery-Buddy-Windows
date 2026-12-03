//! Colour themes: the accent colour the person picks, light/dark mode, and the full palette
//! derived from them. Pure logic (no Windows calls), so it is unit-tested below.
//!
//! Every surface colour is a neutral grey nudged towards the accent, so any accent (preset
//! or custom) gives a coherent theme. Text colours are checked against WCAG contrast so a
//! very light or very dark custom accent still stays readable.

use std::fmt;

/// An opaque sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    r: u8,
    g: u8,
    b: u8,
}

/// Why a colour string could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseColorError {
    /// Not `#RRGGBB` / `RRGGBB` / `#RGB`.
    BadLength(usize),
    /// A character that isn't a hex digit.
    BadDigit,
}

impl fmt::Display for ParseColorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseColorError::BadLength(n) => write!(f, "expected 3 or 6 hex digits, got {n}"),
            ParseColorError::BadDigit => write!(f, "only 0-9 and A-F are allowed"),
        }
    }
}

impl std::error::Error for ParseColorError {}

impl Rgb {
    pub const WHITE: Rgb = Rgb::new(0xff, 0xff, 0xff);
    pub const BLACK: Rgb = Rgb::new(0, 0, 0);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// From `0xRRGGBB`.
    pub const fn from_u32(v: u32) -> Self {
        Self::new((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    /// As `0xRRGGBB`.
    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    pub const fn r(self) -> u8 {
        self.r
    }
    pub const fn g(self) -> u8 {
        self.g
    }
    pub const fn b(self) -> u8 {
        self.b
    }

    /// Reads `#RRGGBB`, `RRGGBB`, `#RGB` or `RGB` (surrounding spaces ignored).
    pub fn parse(s: &str) -> Result<Self, ParseColorError> {
        let t = s.trim();
        let t = t.strip_prefix('#').unwrap_or(t);
        if !t.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ParseColorError::BadDigit);
        }
        let digits: Vec<u8> = t.bytes().map(hex_val).collect();
        match digits.len() {
            6 => Ok(Self::new(digits[0] << 4 | digits[1], digits[2] << 4 | digits[3], digits[4] << 4 | digits[5])),
            3 => Ok(Self::new(digits[0] * 17, digits[1] * 17, digits[2] * 17)),
            n => Err(ParseColorError::BadLength(n)),
        }
    }

    /// `#RRGGBB` in capitals.
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// `self` moved towards `other` by `t` (0 = self, 1 = other), in sRGB space.
    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8;
        Rgb::new(m(self.r, other.r), m(self.g, other.g), m(self.b, other.b))
    }

    /// WCAG relative luminance (0 = black, 1 = white).
    pub fn luminance(self) -> f32 {
        fn lin(c: u8) -> f32 {
            let c = c as f32 / 255.0;
            if c <= 0.039_28 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        }
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// WCAG contrast ratio between two colours (1..=21).
    pub fn contrast(self, other: Rgb) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }
}

fn hex_val(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0, // unreachable: callers check is_ascii_hexdigit first
    }
}

/// The ready-made colour themes. `Custom` is any colour the person picks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Orange,
    Blue,
    Purple,
    Green,
    Red,
    Pink,
    Teal,
    Yellow,
    Graphite,
}

impl Preset {
    pub const ALL: [Preset; 9] =
        [Preset::Orange, Preset::Blue, Preset::Purple, Preset::Green, Preset::Red, Preset::Pink, Preset::Teal, Preset::Yellow, Preset::Graphite];

    pub fn color(self) -> Rgb {
        Rgb::from_u32(match self {
            Preset::Orange => 0xfe5000,
            Preset::Blue => 0x0a84ff,
            Preset::Purple => 0x8b5cf6,
            Preset::Green => 0x22c55e,
            Preset::Red => 0xef4444,
            Preset::Pink => 0xec4899,
            Preset::Teal => 0x14b8a6,
            Preset::Yellow => 0xfbbf24,
            Preset::Graphite => 0x8e8e93,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Preset::Orange => "Orange",
            Preset::Blue => "Blue",
            Preset::Purple => "Purple",
            Preset::Green => "Green",
            Preset::Red => "Red",
            Preset::Pink => "Pink",
            Preset::Teal => "Teal",
            Preset::Yellow => "Yellow",
            Preset::Graphite => "Graphite",
        }
    }

    /// The preset whose colour this is, if any.
    pub fn of(c: Rgb) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.color() == c)
    }
}

/// The default theme colour (#FE5000).
pub const DEFAULT_ACCENT: Rgb = Rgb::from_u32(0xfe5000);

/// Everything a palette is built from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemeSpec {
    pub accent: Rgb,
    pub light: bool,
    /// Nudge the greys towards the accent (off = plain neutral greys).
    pub tint: bool,
}

/// All colours the panel and the on-screen pieces use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub bg: Rgb,
    pub card: Rgb,
    pub card_border: Rgb,
    pub tile: Rgb,
    pub tile_off: Rgb,
    pub hover: Rgb,
    pub text: Rgb,
    pub sub: Rgb,
    /// Fills (sliders, switches, the lit Caps Lock key).
    pub accent: Rgb,
    /// Accent used for text and icons: adjusted until it reads well on cards.
    pub accent_text: Rgb,
    /// Text drawn on top of an accent fill.
    pub on_accent: Rgb,
    pub track: Rgb,
    pub frame: Rgb,
    pub tab_active: Rgb,
    pub batt: Rgb,
    pub batt_off: Rgb,
}

const MIN_TEXT_CONTRAST: f32 = 4.5;

/// Moves `c` towards black (on light cards) or white (on dark cards) until it reaches the
/// contrast needed for text, in small steps so the hue is kept as far as possible.
pub fn readable_on(c: Rgb, background: Rgb, min_contrast: f32) -> Rgb {
    let target = if background.luminance() > 0.5 { Rgb::BLACK } else { Rgb::WHITE };
    let mut t = 0.0;
    let mut out = c;
    while out.contrast(background) < min_contrast && t < 1.0 {
        t += 0.04;
        out = c.mix(target, t);
    }
    out
}

/// White text on the accent when it is legible for bold UI text (3:1), else near-black.
pub fn on_accent(accent: Rgb) -> Rgb {
    if Rgb::WHITE.contrast(accent) >= 3.0 { Rgb::WHITE } else { Rgb::from_u32(0x111111) }
}

impl Palette {
    pub fn new(spec: ThemeSpec) -> Self {
        let a = spec.accent;
        let k = if spec.tint { 1.0 } else { 0.0 };
        let g = |grey: u32, amount: f32| Rgb::from_u32(grey).mix(a, amount * k);
        let base = if spec.light {
            Palette {
                bg: g(0xf9f9f9, 0.04),
                card: Rgb::WHITE,
                card_border: g(0xe3e3e3, 0.14),
                tile: Rgb::WHITE.mix(a, 0.16),
                tile_off: g(0xf0f0f0, 0.05),
                hover: g(0xf2f2f2, 0.07),
                text: Rgb::from_u32(0x1b1b1b),
                sub: g(0x606060, 0.08),
                accent: a,
                accent_text: a,
                on_accent: on_accent(a),
                track: g(0xdedede, 0.14),
                frame: Rgb::from_u32(0xcfcfcf).mix(a, 0.55),
                tab_active: Rgb::WHITE.mix(a, 0.14),
                batt: Rgb::from_u32(0x606060),
                batt_off: Rgb::from_u32(0xb3b3b3),
            }
        } else {
            Palette {
                bg: g(0x141414, 0.035),
                card: g(0x1f1f1f, 0.05),
                card_border: g(0x343434, 0.10),
                tile: Rgb::from_u32(0x1f1f1f).mix(a, 0.22),
                tile_off: g(0x2a2a2a, 0.04),
                hover: g(0x2d2d2d, 0.06),
                text: g(0xf5f5f5, 0.03),
                sub: g(0xaaaaaa, 0.07),
                accent: a,
                accent_text: a,
                on_accent: on_accent(a),
                track: g(0x3a3a3a, 0.08),
                frame: Rgb::from_u32(0x3a3a3a).mix(a, 0.55),
                tab_active: Rgb::from_u32(0x1f1f1f).mix(a, 0.28),
                batt: g(0xd8d8d8, 0.04),
                batt_off: Rgb::from_u32(0x8a8a8a),
            }
        };
        Palette { accent_text: readable_on(a, base.card, MIN_TEXT_CONTRAST), ..base }
    }
}

/// How the panel and pop-ups are backed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backdrop {
    Solid,
    /// See-through background at the chosen opacity.
    Translucent,
    /// No background at all; only the cards are drawn.
    Transparent,
    /// Windows 11 acrylic blur behind the panel (falls back to translucent elsewhere).
    Blur,
}

impl Backdrop {
    pub const ALL: [Backdrop; 4] = [Backdrop::Solid, Backdrop::Translucent, Backdrop::Blur, Backdrop::Transparent];

    pub fn label(self) -> &'static str {
        match self {
            Backdrop::Solid => "Solid",
            Backdrop::Translucent => "Translucent",
            Backdrop::Transparent => "Transparent",
            Backdrop::Blur => "Blur",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Backdrop::Solid => "solid",
            Backdrop::Translucent => "translucent",
            Backdrop::Transparent => "transparent",
            Backdrop::Blur => "blur",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Backdrop::ALL.into_iter().find(|b| b.key() == s)
    }

    /// Opacity of the window background (0..1) for a chosen opacity percentage.
    pub fn window_alpha(self, opacity_pct: u8) -> f32 {
        let o = opacity_pct.min(100) as f32 / 100.0;
        match self {
            Backdrop::Solid => 1.0,
            Backdrop::Translucent | Backdrop::Blur => o,
            Backdrop::Transparent => 0.0,
        }
    }

    /// Opacity of cards and pop-up backgrounds: never fully clear, so text stays readable.
    pub fn card_alpha(self, opacity_pct: u8) -> f32 {
        let o = opacity_pct.min(100) as f32 / 100.0;
        match self {
            Backdrop::Solid => 1.0,
            Backdrop::Translucent => (o + 0.25).clamp(0.55, 1.0),
            Backdrop::Blur => (o + 0.1).clamp(0.45, 1.0),
            Backdrop::Transparent => 0.85,
        }
    }
}

/// Light, dark, or whatever Windows uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::System => "Follow Windows",
            ThemeMode::Light => "Light",
            ThemeMode::Dark => "Dark",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        ThemeMode::ALL.into_iter().find(|m| m.key() == s)
    }

    /// Resolves the mode given what Windows currently uses.
    pub fn is_light(self, windows_light: bool) -> bool {
        match self {
            ThemeMode::System => windows_light,
            ThemeMode::Light => true,
            ThemeMode::Dark => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_forms() {
        assert_eq!(Rgb::parse("#FE5000"), Ok(Rgb::from_u32(0xfe5000)));
        assert_eq!(Rgb::parse("fe5000"), Ok(Rgb::from_u32(0xfe5000)));
        assert_eq!(Rgb::parse("  #f50 "), Ok(Rgb::from_u32(0xff5500)));
        assert_eq!(Rgb::parse("#12345"), Err(ParseColorError::BadLength(5)));
        assert_eq!(Rgb::parse("#zz0000"), Err(ParseColorError::BadDigit));
        assert_eq!(Rgb::parse(""), Err(ParseColorError::BadLength(0)));
    }

    #[test]
    fn hex_round_trip() {
        for p in Preset::ALL {
            assert_eq!(Rgb::parse(&p.color().to_hex()), Ok(p.color()));
        }
    }

    #[test]
    fn contrast_extremes() {
        assert!((Rgb::WHITE.contrast(Rgb::BLACK) - 21.0).abs() < 0.01);
        assert!((Rgb::WHITE.contrast(Rgb::WHITE) - 1.0).abs() < 0.001);
    }

    #[test]
    fn mix_endpoints() {
        let a = Rgb::from_u32(0x102030);
        assert_eq!(a.mix(Rgb::WHITE, 0.0), a);
        assert_eq!(a.mix(Rgb::WHITE, 1.0), Rgb::WHITE);
        assert_eq!(a.mix(Rgb::WHITE, 7.0), Rgb::WHITE, "t is clamped");
    }

    #[test]
    fn accent_text_is_readable_for_every_preset_and_mode() {
        for p in Preset::ALL {
            for light in [false, true] {
                for tint in [false, true] {
                    let pal = Palette::new(ThemeSpec { accent: p.color(), light, tint });
                    assert!(pal.accent_text.contrast(pal.card) >= MIN_TEXT_CONTRAST - 0.05, "{p:?} light={light}");
                    assert!(pal.text.contrast(pal.card) >= 7.0);
                }
            }
        }
    }

    #[test]
    fn readable_for_extreme_custom_colours() {
        for c in [Rgb::WHITE, Rgb::BLACK, Rgb::from_u32(0xffff00), Rgb::from_u32(0x000080)] {
            for light in [false, true] {
                let pal = Palette::new(ThemeSpec { accent: c, light, tint: true });
                assert!(pal.accent_text.contrast(pal.card) >= MIN_TEXT_CONTRAST - 0.05);
            }
        }
    }

    #[test]
    fn white_on_default_orange() {
        assert_eq!(on_accent(DEFAULT_ACCENT), Rgb::WHITE);
        assert_ne!(on_accent(Rgb::from_u32(0xfbbf24)), Rgb::WHITE, "yellow needs dark text");
    }

    #[test]
    fn untinted_greys_are_neutral() {
        let pal = Palette::new(ThemeSpec { accent: DEFAULT_ACCENT, light: false, tint: false });
        assert_eq!(pal.bg, Rgb::from_u32(0x141414));
    }

    #[test]
    fn backdrop_alphas() {
        assert_eq!(Backdrop::Solid.window_alpha(10), 1.0);
        assert_eq!(Backdrop::Transparent.window_alpha(100), 0.0);
        assert!((Backdrop::Translucent.window_alpha(70) - 0.7).abs() < 1e-6);
        assert!(Backdrop::Transparent.card_alpha(0) >= 0.5);
        assert!(Backdrop::Translucent.card_alpha(0) >= 0.55);
        assert_eq!(Backdrop::parse("blur"), Some(Backdrop::Blur));
        assert_eq!(Backdrop::parse("nope"), None);
    }

    #[test]
    fn theme_mode_resolution() {
        assert!(ThemeMode::System.is_light(true));
        assert!(!ThemeMode::System.is_light(false));
        assert!(ThemeMode::Light.is_light(false));
        assert!(!ThemeMode::Dark.is_light(true));
    }
}
