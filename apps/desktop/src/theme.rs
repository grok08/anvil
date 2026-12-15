use rune::Color;
use rune::tok::TextStyle;
use rune_kit::{Kit, PaletteFocus, PaletteSeed, Radius, StateColors, TextRoles};

/// Bundled OpenMono 1.001 regular WOFF2 face (400 weight).
pub const OPENMONO_REGULAR_WOFF2: &[u8] =
    include_bytes!("../../web/public/fonts/openmono-1.001/OpenMono-Regular.woff2");

/// Bundled OpenMono 1.001 bold WOFF2 face (700 weight).
pub const OPENMONO_BOLD_WOFF2: &[u8] =
    include_bytes!("../../web/public/fonts/openmono-1.001/OpenMono-Bold.woff2");

/// Bundled OpenMono 1.001 italic WOFF2 face (400 italic).
pub const OPENMONO_ITALIC_WOFF2: &[u8] =
    include_bytes!("../../web/public/fonts/openmono-1.001/OpenMono-Italic.woff2");

/// SIL Open Font License 1.1 accompanying OpenMono 1.001.
pub const OPENMONO_OFL_LICENSE: &str =
    include_str!("../../web/public/fonts/openmono-1.001/OFL.txt");

/// Canonical bundled font bytes registered into Rune's `AppSpec`.
pub const BUNDLED_FONT_FACES: &[&[u8]] = &[
    OPENMONO_REGULAR_WOFF2,
    OPENMONO_BOLD_WOFF2,
    OPENMONO_ITALIC_WOFF2,
];

/// System UI sans stack matching `apps/web/src/styles/index.css`.
pub const SANS_FAMILY_STACK: &str =
    "Segoe UI Variable Text, Segoe UI Variable, Segoe UI, system-ui, sans-serif";

/// Monospace stack preferring bundled OpenMono with system monospace fallback.
pub const MONO_FAMILY_STACK: &str = "OpenMono, ui-monospace, Consolas, monospace";

/// Descriptor for a bundled static font face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BundledFontFace {
    pub name: &'static str,
    pub weight: f32,
    pub italic: bool,
    pub bytes: &'static [u8],
}

/// All bundled OpenMono faces expected by the desktop shell.
pub const OPENMONO_FACES: [BundledFontFace; 3] = [
    BundledFontFace {
        name: "OpenMono-Regular",
        weight: 400.0,
        italic: false,
        bytes: OPENMONO_REGULAR_WOFF2,
    },
    BundledFontFace {
        name: "OpenMono-Bold",
        weight: 700.0,
        italic: false,
        bytes: OPENMONO_BOLD_WOFF2,
    },
    BundledFontFace {
        name: "OpenMono-Italic",
        weight: 400.0,
        italic: true,
        bytes: OPENMONO_ITALIC_WOFF2,
    },
];

/// Semantic Anvil color tokens mirroring `apps/web/src/styles/index.css`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnvilTokens {
    pub dark: bool,
    pub background: Color,
    pub foreground: Color,
    pub card: Color,
    pub popover: Color,
    pub sidebar: Color,
    pub secondary: Color,
    pub secondary_foreground: Color,
    pub muted: Color,
    pub muted_foreground: Color,
    pub accent: Color,
    pub surface_sunken: Color,
    pub text_secondary: Color,
    pub border: Color,
    pub input: Color,
    pub ring: Color,
    pub brand: Color,
    pub brand_fill: Color,
    pub brand_fill_hover: Color,
    pub brand_foreground: Color,
    pub warning: Color,
    pub destructive: Color,
    pub destructive_foreground: Color,
    pub emerald: Color,
    pub sky: Color,
    pub violet: Color,
    pub rose: Color,
}

fn hex_color(value: &str) -> Color {
    rune::color::hex(value).expect("static Anvil CSS hex color must parse")
}

/// Single Anvil theme adapter mapping Anvil CSS tokens into `rune_kit::Kit` for both light and
/// dark appearances.
pub struct AnvilKit;

impl AnvilKit {
    /// Returns the exact CSS color tokens from `apps/web/src/styles/index.css` for `dark`.
    pub fn tokens(dark: bool) -> AnvilTokens {
        if dark {
            AnvilTokens {
                dark: true,
                background: hex_color("#000000"),
                foreground: hex_color("#ededed"),
                card: hex_color("#0f0f0f"),
                popover: hex_color("#141414"),
                sidebar: hex_color("#0a0a0a"),
                secondary: hex_color("#171717"),
                secondary_foreground: hex_color("#ededed"),
                muted: hex_color("#191919"),
                muted_foreground: hex_color("#a1a1a1"),
                accent: hex_color("#202020"),
                surface_sunken: hex_color("#0d0d0d"),
                text_secondary: hex_color("#b3b3b3"),
                border: hex_color("#262626"),
                input: hex_color("#333333"),
                ring: hex_color("#3a83f7"),
                brand: hex_color("#52a1ff"),
                brand_fill: hex_color("#2c67c5"),
                brand_fill_hover: hex_color("#2456a8"),
                brand_foreground: hex_color("#ffffff"),
                warning: hex_color("#f1ca80"),
                destructive: hex_color("#f87171"),
                destructive_foreground: hex_color("#220e0e"),
                emerald: hex_color("#34d399"),
                sky: hex_color("#38bdf8"),
                violet: hex_color("#a78bfa"),
                rose: hex_color("#fb7185"),
            }
        } else {
            AnvilTokens {
                dark: false,
                background: hex_color("#ffffff"),
                foreground: hex_color("#171717"),
                card: hex_color("#fafafa"),
                popover: hex_color("#ffffff"),
                sidebar: hex_color("#fafafa"),
                secondary: hex_color("#f2f2f2"),
                secondary_foreground: hex_color("#222222"),
                muted: hex_color("#f0f0f0"),
                muted_foreground: hex_color("#666666"),
                accent: hex_color("#eeeeee"),
                surface_sunken: hex_color("#f2f2f2"),
                text_secondary: hex_color("#525252"),
                border: hex_color("#e5e5e5"),
                input: hex_color("#d4d4d4"),
                ring: hex_color("#2c67c5"),
                brand: hex_color("#245cb4"),
                brand_fill: hex_color("#2c67c5"),
                brand_fill_hover: hex_color("#2456a8"),
                brand_foreground: hex_color("#ffffff"),
                warning: hex_color("#876016"),
                destructive: hex_color("#b91c1c"),
                destructive_foreground: hex_color("#ffffff"),
                emerald: hex_color("#047857"),
                sky: hex_color("#0369a1"),
                violet: hex_color("#6d28d9"),
                rose: hex_color("#be123c"),
            }
        }
    }

    /// Maps the Anvil palette, typography, radii, and status roles onto a single `rune_kit::Kit`.
    pub fn kit(dark: bool) -> Kit {
        Self::kit_from_tokens(Self::tokens(dark))
    }

    /// Builds a `rune_kit::Kit` from an `AnvilTokens` snapshot using one shared mapping path.
    pub fn kit_from_tokens(tokens: AnvilTokens) -> Kit {
        let mut kit = Kit::from_palette_focus(
            PaletteSeed {
                bg: tokens.background,
                fg: tokens.foreground,
                accent: tokens.brand_fill,
            },
            PaletteFocus::Custom(tokens.ring),
        );

        kit.c.page = tokens.background;
        kit.c.bg_base = tokens.card;
        kit.c.bg_deep = tokens.sidebar;
        kit.c.layer_01 = tokens.card;
        kit.c.layer_02 = tokens.muted;
        kit.c.layer_03 = tokens.accent;
        kit.c.layer_04 = tokens.input;
        kit.c.bg_inverse = tokens.foreground;
        kit.c.bg_contrast = tokens.foreground;
        kit.c.bg_button_neutral = tokens.secondary;
        kit.c.bg_accent = tokens.brand_fill;
        kit.c.submit_fg = tokens.brand_foreground;
        kit.c.submit_icon = tokens.brand_foreground;
        kit.c.text_base = tokens.foreground;
        kit.c.text_strong = tokens.foreground;
        kit.c.text_muted = tokens.text_secondary;
        kit.c.text_faint = tokens.muted_foreground;
        kit.c.text_inverse = tokens.background;
        kit.c.text_contrast = tokens.background;
        kit.c.text_accent = tokens.brand;
        kit.c.icon_base = tokens.foreground;
        kit.c.icon_muted = tokens.text_secondary;
        kit.c.icon_faint = tokens.muted_foreground;
        kit.c.icon_inverse = tokens.background;
        kit.c.icon_contrast = tokens.background;
        kit.c.icon_accent = tokens.brand;
        kit.c.border_muted = tokens.border;
        kit.c.border_base = tokens.border;
        kit.c.border_strong = tokens.input;
        kit.c.border_focus = tokens.ring;
        kit.c.std_border = tokens.border;
        kit.c.std_icon = tokens.text_secondary;
        kit.c.std_icon_invert = tokens.background;
        kit.c.std_icon_strong = tokens.foreground;
        kit.c.std_text = tokens.foreground;
        kit.c.surface_base = tokens.secondary;
        kit.c.surface_weak = tokens.surface_sunken;
        kit.c.surface_raised = tokens.card;
        kit.c.surface_raised_base = tokens.card;
        kit.c.surface_raised_hover = tokens.accent;
        kit.c.surface_disabled = tokens.muted;
        kit.c.border_weak = tokens.border;
        kit.c.border_hover = tokens.input;
        kit.c.border_active = tokens.ring;
        kit.c.border_disabled = tokens.border;
        kit.c.text_weak = tokens.text_secondary;
        kit.c.text_invert_strong = tokens.background;

        kit.c.warning = StateColors {
            fg: tokens.warning,
            icon: tokens.warning,
            ..kit.c.warning
        };
        kit.c.danger = StateColors {
            fg: tokens.destructive,
            icon: tokens.destructive,
            ..kit.c.danger
        };
        kit.c.success = StateColors {
            fg: tokens.emerald,
            icon: tokens.emerald,
            ..kit.c.success
        };
        kit.c.info = StateColors {
            fg: tokens.sky,
            icon: tokens.sky,
            ..kit.c.info
        };

        kit.roles = TextRoles {
            meta: Some(tokens.text_secondary),
            link: Some(tokens.brand),
            code: Some(tokens.foreground),
            added: Some(tokens.emerald),
            removed: Some(tokens.destructive),
            error: Some(tokens.destructive),
        };
        kit.ty.mono = TextStyle::new(13.0, 400.0).mono().lh(20.0);
        kit.radius = Radius {
            xs: 4.0,
            sm: 6.0,
            md: 8.0,
            lg: 12.0,
            xl: 14.0,
        };
        kit
    }
}
