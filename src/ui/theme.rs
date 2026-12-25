//! Colours, fonts and the default look of egui's own widgets.

use std::sync::Arc;

use eframe::egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, Style, TextStyle, Theme, Vec2, Visuals, vec2,
};

use crate::backend::git::GitStatusKind;
use crate::text::highlight::Token;

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const BG: Color32 = rgb(0x1e1f22);
pub const BG_PANEL: Color32 = rgb(0x2b2d30);
pub const BG_HOVER: Color32 = rgb(0x35373b);
pub const BG_ACTIVE: Color32 = rgb(0x2e436e);
pub const BG_INPUT: Color32 = rgb(0x393b40);
/// Names of files and functions inside a text.
pub const CODE: Color32 = rgb(0xd5b778);
/// What the user has written in a chat.
pub const BG_BUBBLE: Color32 = rgb(0x2c3b57);
pub const BG_CODE: Color32 = rgb(0x17181a);
pub const BG_BANNER: Color32 = rgb(0x3d3223);
pub const BG_ERROR_LINE: Color32 = rgb(0x342527);
pub const BG_ADDED: Color32 = rgb(0x1f3528);
pub const BG_REMOVED: Color32 = rgb(0x3d2529);
pub const BORDER: Color32 = rgb(0x393b40);
pub const BORDER_STRONG: Color32 = rgb(0x4e5157);
pub const TEXT: Color32 = rgb(0xbcbec4);
pub const TEXT_BRIGHT: Color32 = rgb(0xdfe1e5);
pub const TEXT_DIM: Color32 = rgb(0x868a91);
pub const ACCENT: Color32 = rgb(0x3574f0);
pub const ACCENT_HOVER: Color32 = rgb(0x4a84f5);
pub const GREEN: Color32 = rgb(0x6aab73);
pub const YELLOW: Color32 = rgb(0xe0c46c);
pub const RED: Color32 = rgb(0xf75464);
/// The colour of Git's own sign.
pub const GIT: Color32 = rgb(0xf05033);
pub const ORANGE: Color32 = rgb(0xe08855);
pub const BLUE: Color32 = rgb(0x56a8f5);
pub const SELECTION: Color32 = rgb(0x214283);
/// Behind words that were looked for.
pub const MARK: Color32 = rgb(0x6b551c);

/// Colours of the lanes in the commit graph.
pub const LANES: [Color32; 8] = [
    BLUE,
    GREEN,
    YELLOW,
    rgb(0xc77dbb),
    ORANGE,
    rgb(0x4fc1c9),
    RED,
    rgb(0xa9b837),
];

/// Fill, border and text of the badges in the commit graph.
pub const BADGE_BRANCH: [Color32; 3] = [rgb(0x26392a), rgb(0x3f6b46), rgb(0x8fd19a)];
pub const BADGE_REMOTE: [Color32; 3] = [rgb(0x2f2a3d), rgb(0x5a4a78), rgb(0xb9a3e3)];
pub const BADGE_TAG: [Color32; 3] = [rgb(0x3a3423), rgb(0x6e6032), YELLOW];
pub const BADGE_HEAD: [Color32; 3] = [rgb(0x25324d), ACCENT, rgb(0x8fb4ff)];
pub const BADGE_OTHER: [Color32; 3] = [BG_PANEL, BORDER_STRONG, TEXT_DIM];

pub fn git_color(status: Option<GitStatusKind>) -> Option<Color32> {
    status.map(|status| match status {
        GitStatusKind::Modified => YELLOW,
        GitStatusKind::Added | GitStatusKind::Untracked => GREEN,
        GitStatusKind::Deleted => RED,
        GitStatusKind::Conflict => ORANGE,
    })
}

pub fn token_color(token: Option<Token>) -> Color32 {
    match token {
        None => TEXT,
        Some(Token::Comment) => TEXT_DIM,
        Some(Token::Keyword) => rgb(0xcf8e6d),
        Some(Token::String) => GREEN,
        Some(Token::Number) => rgb(0x2aacb8),
        Some(Token::Title) => BLUE,
        Some(Token::Meta) => rgb(0xb3ae60),
        Some(Token::Property) => rgb(0xc77dbb),
        Some(Token::Tag) => rgb(0xd5b778),
    }
}

pub const TEXT_SIZE: f32 = 13.0;

pub fn sans(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    let mut add = |name: &str, data: &'static [u8]| {
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_static(data)));
    };
    add(
        "sans",
        include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
    );
    add(
        "bold",
        include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"),
    );
    add(
        "mono",
        include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf"),
    );
    add("icons", include_bytes!("../../assets/fonts/icons.ttf"));
    // The other fonts fill in for characters the first one lacks.
    let families = [
        (FontFamily::Proportional, vec!["sans", "mono"]),
        (FontFamily::Monospace, vec!["mono", "sans"]),
        (FontFamily::Name("bold".into()), vec!["bold", "mono"]),
        (FontFamily::Name("icons".into()), vec!["icons"]),
    ];
    for (family, names) in families {
        fonts
            .families
            .insert(family, names.into_iter().map(String::from).collect());
    }
    fonts
}

pub fn install(ctx: &Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(Theme::Dark);
    ctx.set_style_of(Theme::Dark, style());
}

fn style() -> Style {
    let mut style = Style {
        visuals: Visuals::dark(),
        ..Default::default()
    };
    for (text_style, font) in [
        (TextStyle::Small, sans(11.0)),
        (TextStyle::Body, sans(TEXT_SIZE)),
        (TextStyle::Button, sans(TEXT_SIZE)),
        (TextStyle::Heading, bold(22.0)),
        (TextStyle::Monospace, mono(12.0)),
    ] {
        style.text_styles.insert(text_style, font);
    }

    let spacing = &mut style.spacing;
    spacing.item_spacing = vec2(6.0, 6.0);
    spacing.button_padding = vec2(10.0, 4.0);
    spacing.menu_margin = Margin::same(5);
    spacing.interact_size = vec2(22.0, 22.0);
    spacing.tooltip_width = 460.0;
    spacing.scroll.bar_width = 8.0;
    spacing.scroll.floating_width = 5.0;
    spacing.scroll.fade.strength = 0.0;

    style.interaction.tooltip_delay = 0.4;
    style.interaction.selectable_labels = false;
    style.always_scroll_the_only_direction = true;
    // Interfaces for work should answer at once.
    style.animation_time = 0.0;
    style.scroll_animation = eframe::egui::style::ScrollAnimation::none();

    let visuals = &mut style.visuals;
    visuals.panel_fill = BG;
    visuals.window_fill = BG_PANEL;
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.extreme_bg_color = BG;
    visuals.text_edit_bg_color = Some(BG);
    visuals.faint_bg_color = BG_PANEL;
    visuals.hyperlink_color = BLUE;
    visuals.warn_fg_color = YELLOW;
    visuals.error_fg_color = RED;
    visuals.selection.bg_fill = SELECTION;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(110),
    };
    visuals.disabled_alpha = 0.45;
    let widgets = &mut visuals.widgets;
    let states = [
        (&mut widgets.noninteractive, BG_PANEL, BORDER, TEXT),
        (&mut widgets.inactive, BG_INPUT, BORDER_STRONG, TEXT),
        (&mut widgets.hovered, BG_HOVER, BORDER_STRONG, TEXT_BRIGHT),
        (&mut widgets.active, BG_ACTIVE, ACCENT, TEXT_BRIGHT),
        (&mut widgets.open, BG_HOVER, BORDER_STRONG, TEXT_BRIGHT),
    ];
    for (state, fill, border, text) in states {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, border);
        state.fg_stroke = Stroke::new(1.0, text);
        state.corner_radius = CornerRadius::same(5);
        state.expansion = 0.0;
    }
    style
}

/// Size of the window when it is opened for the first time, and the least it can be.
pub const WINDOW_SIZE: Vec2 = vec2(1280.0, 800.0);
pub const MIN_WINDOW_SIZE: Vec2 = vec2(800.0, 500.0);
