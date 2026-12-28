//! The colours, by the job each one does. The UI paints its own background, so a theme looks the same in any terminal.

use std::sync::OnceLock;

use ratatui::style::Color;

/// The themes, by the name `--theme` takes. The first is the default.
pub const NAMES: [&str; 2] = ["tokyonight", "carbonfox"];

static ACTIVE: OnceLock<usize> = OnceLock::new();

/// Number of the theme called `name`.
pub fn index(name: &str) -> Option<usize> {
    NAMES.iter().position(|n| n.eq_ignore_ascii_case(name))
}

/// Chooses the theme for this run. Has to happen before anything is drawn.
pub fn set(theme: usize) {
    let _ = ACTIVE.set(theme.min(NAMES.len() - 1));
}

fn active() -> usize {
    ACTIVE.get().copied().unwrap_or(0)
}

/// Whether function names and constants in source code are bold. Carbonfox here follows a
/// nightfox.nvim setup that has them so (and comments in italics, which every theme does).
pub fn bold_code() -> bool {
    active() == 1
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    static TRUECOLOR: OnceLock<bool> = OnceLock::new();
    if *TRUECOLOR.get_or_init(|| matches!(std::env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit"))) {
        Color::Rgb(r, g, b)
    } else {
        Color::Indexed(xterm256(r, g, b))
    }
}

/// For terminals without 24-bit colour: the nearest entry of the xterm 256 palette (6x6x6 cube or grey ramp).
fn xterm256(r: u8, g: u8, b: u8) -> u8 {
    let level = |v: u8| match v {
        0..48 => 0u8,
        48..115 => 1,
        _ => (v - 35) / 40,
    };
    let value = |l: u8| if l == 0 { 0i32 } else { 55 + 40 * l as i32 };
    let dist = |c: [i32; 3]| (c[0] - r as i32).pow(2) + (c[1] - g as i32).pow(2) + (c[2] - b as i32).pow(2);
    let (lr, lg, lb) = (level(r), level(g), level(b));
    let grey = ((r as i32 + g as i32 + b as i32) / 3 - 8).clamp(0, 230) / 10;
    if dist([8 + 10 * grey; 3]) < dist([value(lr), value(lg), value(lb)]) { 232 + grey as u8 } else { 16 + 36 * lr + 6 * lg + lb }
}

/// One function per colour, with its value in each theme: `[tokyonight] [carbonfox]`.
macro_rules! palette {
    ($($(#[$doc:meta])* $name:ident = $([$r:literal $g:literal $b:literal])+;)*) => {
        $($(#[$doc])* pub fn $name() -> Color {
            let (r, g, b) = [$(($r, $g, $b)),+][active()];
            rgb(r, g, b)
        })*

        /// Every colour of theme number `theme`, by name.
        #[cfg(test)]
        fn colours(theme: usize) -> Vec<(&'static str, (u8, u8, u8))> {
            vec![$((stringify!($name), [$(($r, $g, $b)),+][theme])),*]
        }
    };
}

// Carbonfox is nightfox.nvim's palette: https://github.com/EdenEast/nightfox.nvim (lua/nightfox/palette/carbonfox.lua).
palette! {
    bg = [26 27 38] [0x16 0x16 0x16];
    /// Status and hint bars, pop-ups.
    bg_dark = [26 27 38] [0x0c 0x0c 0x0c];
    /// The cursor line, and the selected row of a list that is not focused.
    cursor_bg = [36 40 59] [0x2a 0x2a 0x2a];
    /// The selected row of the focused list.
    sel_bg = [46 60 100] [0x52 0x52 0x53];
    /// The line being executed, and the arrow on it.
    pc_bg = [62 56 30] [0x1e 0x3d 0x3d];
    pc = [224 175 104] [0x3d 0xdb 0xd9];
    fg = [192 202 245] [0xf2 0xf4 0xf8];
    /// Secondary text and line numbers.
    dim = [96 105 148] [0x7b 0x7c 0x7e];
    border = [59 66 97] [0x53 0x53 0x53];
    /// Focused pane, active tab, keys.
    accent = [122 162 247] [0x78 0xa9 0xff];
    red = [247 118 142] [0xee 0x53 0x96];
    /// Also strings, in code and in values.
    green = [158 206 106] [0x25 0xbe 0x6a];
    /// What should be noticed: a stopped program, a changed value, a note.
    warn = [224 175 104] [0xbe 0x95 0xff];
    /// Names of variables in the data panes.
    name = [125 207 255] [0x33 0xb1 0xff];

    // Source code.
    comment = [96 105 148] [0x6e 0x6f 0x70];
    keyword = [187 154 247] [0xbe 0x95 0xff];
    number = [255 158 100] [0x3d 0xdb 0xd9];
    func = [122 162 247] [0x8c 0xb6 0xff];
    ty = [125 207 255] [0x08 0xbd 0xba];
    constant = [125 207 255] [0x5a 0xe0 0xdf];
    /// Macros, attributes, preprocessor lines.
    preproc = [115 218 202] [0xff 0x91 0xc1];
    ident = [192 202 245] [0xdf 0xdf 0xe0];
    /// Operators and brackets.
    punct = [192 202 245] [0xb6 0xb8 0xbb];
}

#[cfg(test)]
#[test]
fn maps_colours_onto_the_256_palette() {
    assert_eq!(xterm256(0, 0, 0), 16);
    assert_eq!(xterm256(255, 255, 255), 231);
    assert_eq!(xterm256(255, 0, 0), 196);
    assert_eq!(xterm256(0, 0, 255), 21);
    // Near-greys use the grey ramp, so the dark background stays dark instead of becoming black or mid-grey.
    assert_eq!(xterm256(26, 27, 38), 234);
    assert_eq!(xterm256(128, 128, 128), 244);
    // Every palette colour maps somewhere in range.
    for (r, g, b) in [(36, 40, 59), (192, 202, 245), (247, 118, 142), (158, 206, 106), (224, 175, 104)] {
        assert!(xterm256(r, g, b) >= 16);
    }
}

#[cfg(test)]
#[test]
fn carbonfox_has_the_colours_of_its_source() {
    assert_eq!((index("carbonfox"), index("CarbonFox"), index("tokyonight"), index("solarized")), (Some(1), Some(1), Some(0), None));
    let colour = |theme: usize, name: &str| {
        let (r, g, b) = colours(theme).into_iter().find(|c| c.0 == name).unwrap_or_else(|| panic!("no colour {name}")).1;
        format!("{r:02x}{g:02x}{b:02x}")
    };
    // As in nightfox.nvim's carbonfox palette and its terminal themes.
    for (name, hex) in [
        ("bg", "161616"),
        ("bg_dark", "0c0c0c"),
        ("fg", "f2f4f8"),
        ("cursor_bg", "2a2a2a"),
        ("sel_bg", "525253"),
        ("border", "535353"),
        ("accent", "78a9ff"),
        ("red", "ee5396"),
        ("green", "25be6a"),
        ("warn", "be95ff"),
        ("dim", "7b7c7e"),
        ("comment", "6e6f70"),
        ("keyword", "be95ff"),
        ("number", "3ddbd9"),
        ("func", "8cb6ff"),
        ("ty", "08bdba"),
        ("constant", "5ae0df"),
        ("preproc", "ff91c1"),
        ("ident", "dfdfe0"),
        ("punct", "b6b8bb"),
    ] {
        assert_eq!(colour(1, name), hex, "{name}");
    }
    // The default theme is the one in use unless another is chosen, and stays as it was.
    assert_eq!((colour(0, "bg"), colour(0, "accent"), colour(0, "bg_dark")), ("1a1b26".to_string(), "7aa2f7".to_string(), "1a1b26".to_string()));
    assert_eq!((active(), bold_code(), bg()), (0, false, rgb(26, 27, 38)));
}
