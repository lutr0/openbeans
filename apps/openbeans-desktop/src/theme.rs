//! OpenBeans design system tokens, typography, and theme palettes.
//!
//! Two appearances switchable at runtime (`Cmd+T`):
//! - Espresso Obsidian Dark (default)
//! - Archival Paper Light

use std::sync::LazyLock;

use rune::{Color, Curve, Easing, SelectionStyle, Shadow, TextStyle};
use rune_kit::ScrollBarStyle;

/// OpenType feature string enforcing tabular lining numerals on all figures, dates, and counts.
pub const TNUM: &str = "\"tnum\", \"lnum\"";

/// Embedded OFL fonts (Inter Regular/Medium/SemiBold + IBM Plex Mono Regular) for `AppSpec::fonts`.
pub const FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf"),
];

/// Primary sans and monospace family names for `AppSpec::families`.
pub const FAMILIES: (&str, &str) = ("Inter", "IBM Plex Mono");

/// Subtle ease-out hover transition (90 ms).
pub const HOVER: Curve = Curve::tween(0.09, Easing::EASE_OUT);

/// Tabular sans-serif style with proportional line height.
pub const fn sans(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
        .lh(line_height_for(size))
        .features(TNUM)
}

/// Tabular monospace style for amounts, dates, codes, and `.beancount` source.
pub const fn mono(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
        .mono()
        .lh(line_height_for(size))
        .features(TNUM)
}

const fn line_height_for(size: f32) -> f32 {
    if size <= 11.0 {
        15.0
    } else if size <= 12.0 {
        16.0
    } else if size <= 13.0 {
        18.0
    } else if size <= 14.0 {
        20.0
    } else if size <= 16.0 {
        22.0
    } else if size <= 20.0 {
        26.0
    } else if size <= 24.0 {
        30.0
    } else {
        size * 1.2
    }
}

fn hex(code: &str) -> Color {
    rune::color::hex(code).expect("valid OpenBeans hex color token")
}

/// Complete color palette for one appearance (Espresso Obsidian Dark or Archival Paper Light).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub canvas: Color,
    pub rail: Color,
    pub surface: Color,
    pub surface2: Color,
    pub hairline: Color,
    pub edge: Color,
    pub ink: Color,
    pub secondary: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub tint: Color,
    pub green: Color,
    pub red: Color,
    pub amber: Color,
    pub blue: Color,
}

impl Palette {
    /// Returns the cached palette for dark (Espresso Obsidian) or light (Archival Paper) mode.
    pub fn new(dark: bool) -> Self {
        static DARK: LazyLock<Palette> = LazyLock::new(Palette::build_dark);
        static LIGHT: LazyLock<Palette> = LazyLock::new(Palette::build_light);
        if dark { *DARK } else { *LIGHT }
    }

    fn build_dark() -> Self {
        Self {
            dark: true,
            canvas: hex("#0E1013"),
            rail: hex("#090B0D"),
            surface: hex("#14171C"),
            surface2: hex("#1C2027"),
            hairline: hex("#252A33"),
            edge: hex("#323844"),
            ink: hex("#F2F4F7"),
            secondary: hex("#9DA5B4"),
            muted: hex("#687283"),
            accent: hex("#E08B4F"),
            accent_hover: hex("#EA9C64"),
            tint: hex("#E08B4F24"),
            green: hex("#34D399"),
            red: hex("#F87171"),
            amber: hex("#FBBF24"),
            blue: hex("#60A5FA"),
        }
    }

    fn build_light() -> Self {
        Self {
            dark: false,
            canvas: hex("#F7F5F0"),
            rail: hex("#EFECE4"),
            surface: hex("#FFFFFF"),
            surface2: hex("#F0EDE6"),
            hairline: hex("#E0DACD"),
            edge: hex("#CFC7B6"),
            ink: hex("#17191D"),
            secondary: hex("#575E6B"),
            muted: hex("#858C99"),
            accent: hex("#B85A1A"),
            accent_hover: hex("#9E4B14"),
            tint: hex("#B85A1A1A"),
            green: hex("#0D7A52"),
            red: hex("#C23B2B"),
            amber: hex("#B45309"),
            blue: hex("#2563EB"),
        }
    }

    /// Subtle neutral hover wash for transparent interactive chrome.
    pub fn hover(&self) -> Color {
        if self.dark {
            self.ink.alpha(0.055)
        } else {
            self.ink.alpha(0.048)
        }
    }

    /// Subtle neutral press wash for interactive chrome.
    pub fn pressed(&self) -> Color {
        if self.dark {
            self.ink.alpha(0.10)
        } else {
            self.ink.alpha(0.09)
        }
    }

    /// High-contrast ink for labels placed on solid `accent` backgrounds.
    pub fn on_accent(&self) -> Color {
        if self.dark { self.canvas } else { self.surface }
    }

    /// Translucent backdrop scrim for floating modals and the command omnibox.
    pub fn scrim(&self) -> Color {
        if self.dark {
            hex("#040608B8")
        } else {
            hex("#17191D4D")
        }
    }

    /// Text selection highlight color.
    pub fn selection(&self) -> Color {
        self.blue.alpha(if self.dark { 0.30 } else { 0.22 })
    }

    /// Text input selection styling.
    pub fn selection_style(&self) -> SelectionStyle {
        SelectionStyle::new(self.selection())
    }

    /// Soft drop shadow for menus, popovers, and toasts.
    pub fn shadow_menu(&self) -> Shadow {
        Shadow {
            x: 0.0,
            y: 8.0,
            blur: 24.0,
            spread: 0.0,
            color: if self.dark {
                hex("#00000080")
            } else {
                hex("#17191D24")
            },
            inset: false,
        }
    }

    /// Deep drop shadow for the floating `Cmd+K` omnibox and modal overlays.
    pub fn shadow_modal(&self) -> Shadow {
        Shadow {
            x: 0.0,
            y: 18.0,
            blur: 48.0,
            spread: 0.0,
            color: if self.dark {
                hex("#000000A8")
            } else {
                hex("#17191D33")
            },
            inset: false,
        }
    }

    /// Sleek 4px overlay scroll bar tuned to the active theme.
    pub fn scroll_bar(&self) -> ScrollBarStyle {
        let thumb = self.muted.alpha(if self.dark { 0.45 } else { 0.40 });
        ScrollBarStyle::native(thumb, self.secondary).inside()
    }
}
