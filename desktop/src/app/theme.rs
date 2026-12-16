//! Console appearance: Argus-inspired Windows 11 Fluent palette, system-following
//! theme, Mica or opaque fallback, and the saved sidebar/auto-refresh defaults.

mod appearance;
pub mod backdrop;
pub(crate) use appearance::{panel_surface, set_wallpaper};

use gpui_kit::component::{Theme, ThemeMode as ComponentThemeMode};
use gpui_kit::{App, Hsla, Rgba, Window, WindowBackgroundAppearance};

use crate::config::{
    AccentMode, AutoRefresh, BackgroundTint, DarkStyle, DesktopConfig, MotionPreference,
    SidebarMode, ThemeMode,
};
use crate::overview::Tone;

/// Expanded rail width.
pub const SIDEBAR_EXPANDED_WIDTH: f32 = 180.;
/// Icon-only rail width.
pub const SIDEBAR_ICON_WIDTH: f32 = 56.;
/// Below this width the rail always uses icons only.
pub const SIDEBAR_COLLAPSE_WIDTH: f32 = 800.;

fn hex_rgba(rgb: u32, alpha: f32) -> Hsla {
    let channel = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.0;
    Hsla::from(Rgba {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: alpha,
    })
}

fn hex(rgb: u32) -> Hsla {
    hex_rgba(rgb, 1.0)
}

/// The semantic colour for a status tone. The status cards, dots, log rows and
/// settings/overview status lines all resolve their ink through this one rule.
pub fn tone_color(tone: Tone, theme: &Theme) -> Hsla {
    match tone {
        Tone::Good => theme.success,
        Tone::Warn => theme.warning,
        Tone::Bad => theme.danger,
        Tone::Neutral => theme.muted_foreground,
    }
}

/// Soft cell/badge tint inspired by Argus's subtle heat cells.
pub fn heat_tint(tone: Tone, theme: &Theme) -> Hsla {
    let alpha = if theme.is_dark() { 0.18 } else { 0.11 };
    match tone {
        Tone::Good => theme.success.opacity(alpha),
        Tone::Warn => theme.warning.opacity(alpha),
        Tone::Bad => theme.danger.opacity(alpha),
        Tone::Neutral => theme.muted.opacity(0.0),
    }
}

/// Navigation uses neutral fills. Only the position marker takes the accent.
pub fn nav_selected_surface(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        hex(0x333333)
    } else {
        hex(0xe6e6e6)
    }
}

pub(super) fn nav_interaction_surfaces(theme: &Theme, selected: bool) -> (Hsla, Hsla) {
    match (theme.is_dark(), selected) {
        (true, true) => (hex(0x3b3b3b), hex(0x2e2e2e)),
        (false, true) => (hex(0xdedede), hex(0xd6d6d6)),
        (true, false) => (
            gpui_kit::white().opacity(0.05),
            gpui_kit::white().opacity(0.08),
        ),
        (false, false) => (
            gpui_kit::black().opacity(0.04),
            gpui_kit::black().opacity(0.07),
        ),
    }
}

/// Indicator bar color on the left of the active sidebar item.
pub fn nav_indicator_color(theme: &Theme) -> Hsla {
    theme.primary
}

/// Stable by model ordinal, independent of usage rank or filtering.
/// Fixed swatches avoid a palette search on the render thread. After the
/// initial hues, each new swatch maximizes separation in OKLab and sRGB
/// from the previous ones, including the grouped remainder. Dark swatches
/// keep relative luminance between 0.18 and 0.35.
pub(crate) fn model_color(theme: &Theme, index: Option<usize>) -> Hsla {
    const DARK: [u32; 80] = [
        0x5280d2, 0x42a581, 0xd67858, 0xaf54d9, 0xd95988, 0x3aa6b2, 0xcb9040, 0x239ad9, 0xc169ad,
        0x83a64e, 0x238c23, 0xd93f23, 0x9a6977, 0x937723, 0x23af4d, 0x548554, 0x5b7e9a, 0xc485d9,
        0xc49385, 0x77a1d2, 0xaf6246, 0x69932a, 0x9aa177, 0xd9385b, 0x238585, 0xcb3fa8, 0xaf93b6,
        0xc47023, 0xaf9a23, 0xa8855b, 0xd962d2, 0x85709a, 0x237eb6, 0x709370, 0xbd5b69, 0x70a89a,
        0x7069d9, 0x9a93d9, 0xa87e93, 0xd985a1, 0x7e7e54, 0x778caf, 0xa15bb6, 0xb65b8c, 0xd9387e,
        0x3fa15b, 0x2377d9, 0xd95b46, 0x939338, 0x239362, 0x3fa8d2, 0xd2777e, 0x5baf70, 0x3f9a23,
        0x69af38, 0xa877d9, 0x388ca1, 0x548c7e, 0xc44dc4, 0xc45431, 0xd97ec4, 0x5b9abd, 0x23afa1,
        0x6277b6, 0x7e85d9, 0x935bd2, 0x388cc4, 0x937046, 0x9393bd, 0xa177af, 0xaf7e77, 0xb69a69,
        0xbd69cb, 0xd95469, 0x549a9a, 0x4d8531, 0xd95bb6, 0xaf8c3f, 0xd97e31, 0x8c9362,
    ];
    const LIGHT_EXTRA: [u32; 72] = [
        0xb90a9d, 0x5e570a, 0xe357d5, 0x8f3465, 0x3b3bdc, 0xb26c96, 0x0a7a0a, 0x7a8142, 0x4296c7,
        0x7a26b9, 0x9d340a, 0xe33b81, 0x2d579d, 0x0a6550, 0xc00a5e, 0xab3bd5, 0xa48f11, 0xb273e3,
        0x3b7a50, 0x499d7a, 0x884996, 0xdc6c73, 0xd534b2, 0x8f572d, 0x5e50b2, 0x578811, 0xb20a2d,
        0xa46565, 0xb24281, 0x6c3be3, 0x1f81b2, 0x9d81b9, 0x346518, 0xe35ea4, 0xc0491f, 0xc04257,
        0x115e7a, 0x961f8f, 0x1f88e3, 0x5065e3, 0xa4650a, 0x9d57b9, 0x1850c0, 0xe35034, 0x658fe3,
        0x6581b2, 0x654981, 0xc76cc0, 0xab8850, 0x7a961f, 0x960ab2, 0xe31f57, 0xd50a81, 0x5e6c2d,
        0x349da4, 0x816ca4, 0xa434ab, 0x9657e3, 0x9d3442, 0x0a6c9d, 0x1f57e3, 0x268f65, 0x816c11,
        0xc7110a, 0x426cb2, 0xc050ab, 0x81965e, 0xc0816c, 0x9d7a2d, 0x579650, 0x2d7a8f, 0x1f960a,
    ];
    let remainder = if theme.is_dark() {
        theme.chart_2
    } else {
        hex(0x64748b)
    };
    let Some(index) = index else {
        return remainder;
    };
    let slot = index % DARK.len();
    let swatch = if theme.is_dark() {
        hex(DARK[slot])
    } else {
        // Retain the five theme series and the three original extensions.
        match slot {
            0 => theme.chart_1,
            1 => theme.chart_3,
            2 => hex(0xc26840),
            3 => theme.chart_2,
            4 => theme.chart_5,
            5 => hex(0x0f8a85),
            6 => theme.chart_4,
            7 => hex(0x7d6bd1),
            _ => hex(LIGHT_EXTRA[slot - 8]),
        }
    };
    if index < DARK.len() {
        return swatch;
    }
    // Beyond the measured palette, vary the tint rather than repeating
    // exactly or introducing a high-luminance hue on a dark background.
    let cycle = (index / DARK.len()) as f32;
    let mix = 0.12 + 0.23 * (cycle * 0.618034).fract();
    gpui_kit::Rgba::from(swatch)
        .blend(gpui_kit::Rgba::from(remainder).opacity(mix))
        .into()
}

/// The saved appearance choices the shell consumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppearanceSettings {
    pub theme: ThemeMode,
    pub sidebar: SidebarMode,
    pub reduced_motion: MotionPreference,
    pub reduce_transparency: bool,
    pub auto_refresh: AutoRefresh,
    pub accent: AccentMode,
}

impl AppearanceSettings {
    pub fn from_config(config: &DesktopConfig) -> Self {
        Self {
            theme: config.theme,
            sidebar: config.settings.sidebar,
            reduced_motion: config.settings.reduced_motion,
            reduce_transparency: config.settings.reduce_transparency,
            auto_refresh: config.settings.auto_refresh,
            accent: config.settings.accent,
        }
    }
}

/// The window backdrop for the current transparency choice.
///
/// Mica is the Windows 11 material; 「降低透明」 always asks for an opaque
/// surface so unsupported or deliberately reduced environments never show a
/// half-transparent or black window.
pub fn window_background(reduced: bool) -> WindowBackgroundAppearance {
    if reduced {
        WindowBackgroundAppearance::Opaque
    } else {
        WindowBackgroundAppearance::MicaBackdrop
    }
}

/// The shell surface color: opaque when transparency is reduced, otherwise a
/// translucent theme background that lets the Mica backdrop show through.
///
/// The test asserts the alpha only; [`shell_surface`] keeps the actual color in
/// step with the current light/dark theme while reusing the same alpha policy.
pub fn shell_background(config: &DesktopConfig) -> Hsla {
    let base = match config.theme {
        ThemeMode::Dark => hex(0x1c1d20),
        ThemeMode::Light | ThemeMode::System => hex(0xf3f5f8),
    };
    if config.settings.reduce_transparency {
        base
    } else {
        base.opacity(0.62)
    }
}

/// The current-theme surface used by the title bar, sidebar and content root.
pub fn shell_surface(config: &DesktopConfig, cx: &App) -> Hsla {
    let base = Theme::global(cx).background;
    match appearance::effective(config, cx) {
        crate::config::Material::Solid => base,
        _ => base.opacity(if Theme::global(cx).is_dark() {
            0.68
        } else {
            0.62
        }),
    }
}

/// Applies the Argus-inspired Windows 11 Fluent palette onto the active theme.
///
/// Light mode puts crisp white cards on a cool light-gray Mica canvas; dark mode
/// puts slightly elevated slate cards on a deep charcoal Mica canvas (never harsh
/// pitch-black or heavy cement-gray blocks).
pub fn apply_palette(cx: &mut App) {
    let dark = Theme::global(cx).is_dark();
    Theme::update(cx, |theme| {
        // Use GPUI's single edge for focus. The outer halo is clipped in scrolled cards.
        theme.focus_ring = false;
        if dark {
            // Deep charcoal canvas + subtly lifted slate cards (Argus dark).
            theme.background = hex(0x1c1d20);
            theme.foreground = hex(0xf1f3f6);
            theme.muted = hex(0x2d2f36);
            theme.muted_foreground = hex(0x9aa1ad);
            theme.border = hex_rgba(0xffffff, 0.085);
            theme.input = hex_rgba(0xffffff, 0.14);
            theme.ring = hex(0xa9afb9);

            // Cards & elevated controls
            theme.secondary = hex(0x25262b);
            theme.secondary_hover = hex(0x2d2f36);
            theme.secondary_active = hex(0x343740);
            theme.secondary_foreground = hex(0xf1f3f6);
            theme.group_box = hex(0x25262b);
            theme.group_box_foreground = hex(0xf1f3f6);

            // Shell surfaces
            theme.sidebar = hex(0x1c1d20);
            theme.sidebar_foreground = hex(0xe5e8ee);
            theme.sidebar_border = hex_rgba(0xffffff, 0.06);
            theme.sidebar_accent = hex(0x2b2d34);
            theme.sidebar_accent_foreground = hex(0xffffff);
            theme.title_bar = hex(0x1c1d20);
            theme.title_bar_border = hex_rgba(0xffffff, 0.06);
            theme.status_bar = hex(0x18191c);
            theme.status_bar_border = hex_rgba(0xffffff, 0.07);
            theme.popover = hex(0x282a30);
            theme.popover_foreground = hex(0xf1f3f6);

            // Unified restrained Windows cobalt accent
            theme.primary = hex(0x2b84ea);
            theme.primary_hover = hex(0x3d92f2);
            theme.primary_active = hex(0x1e6fd0);
            theme.primary_foreground = hex(0xffffff);
            theme.button_primary = hex(0x2b84ea);
            theme.button_primary_hover = hex(0x3d92f2);
            theme.button_primary_active = hex(0x1e6fd0);
            theme.button_primary_foreground = hex(0xffffff);
            theme.button = hex(0x2a2c32);
            theme.button_hover = hex(0x33363e);
            theme.button_active = hex(0x3b3f48);
            theme.button_foreground = hex(0xf1f3f6);
            theme.button_secondary = hex(0x2a2c32);
            theme.button_secondary_hover = hex(0x33363e);
            theme.button_secondary_active = hex(0x3b3f48);
            theme.button_secondary_foreground = hex(0xf1f3f6);
            theme.accent = hex_rgba(0x4da3ff, 0.14);
            theme.accent_foreground = hex(0x93c5fd);
            theme.switch = hex(0x3d4049);
            theme.switch_thumb = hex(0xffffff);

            // Tables & lists
            theme.table = hex(0x25262b);
            theme.table_head = hex(0x212227);
            theme.table_head_foreground = hex(0x9aa1ad);
            theme.table_even = hex_rgba(0xffffff, 0.018);
            theme.table_hover = hex_rgba(0xffffff, 0.045);
            theme.table_active = hex_rgba(0x4da3ff, 0.14);
            theme.table_active_border = hex_rgba(0x4da3ff, 0.45);
            theme.table_row_border = hex_rgba(0xffffff, 0.055);
            theme.colors.list = hex(0x25262b);
            theme.list_head = hex(0x212227);
            theme.list_even = hex_rgba(0xffffff, 0.018);
            theme.list_hover = hex_rgba(0xffffff, 0.045);
            theme.list_active = hex_rgba(0x4da3ff, 0.14);
            theme.list_active_border = hex_rgba(0x4da3ff, 0.45);

            // Fixed semantic status tones
            theme.success = hex(0x34d399);
            theme.warning = hex(0xfbbf24);
            theme.danger = hex(0xf87171);

            // Multi-metric Argus chart series (cobalt, violet, emerald, amber, crimson)
            theme.chart_1 = hex(0x4da3ff);
            theme.chart_2 = hex(0x8e75c5);
            theme.chart_3 = hex(0x34d399);
            theme.chart_4 = hex(0xf59e0b);
            theme.chart_5 = hex(0xf87171);
            theme.chart_grid = hex_rgba(0xffffff, 0.065);
        } else {
            // Cool light Mica canvas + crisp porcelain-white cards (Argus light).
            theme.background = hex(0xf3f5f8);
            theme.foreground = hex(0x181a1f);
            theme.muted = hex(0xe8ecf2);
            theme.muted_foreground = hex(0x5f6672);
            theme.border = hex_rgba(0x0f172a, 0.08);
            theme.input = hex_rgba(0x0f172a, 0.14);
            theme.ring = hex(0x606872);

            // Cards & elevated controls — brighter than the canvas!
            theme.secondary = hex(0xfcfdfe);
            theme.secondary_hover = hex(0xf5f7fb);
            theme.secondary_active = hex(0xedf1f7);
            theme.secondary_foreground = hex(0x181a1f);
            theme.group_box = hex(0xfcfdfe);
            theme.group_box_foreground = hex(0x181a1f);

            // Shell surfaces
            theme.sidebar = hex(0xf3f5f8);
            theme.sidebar_foreground = hex(0x272b33);
            theme.sidebar_border = hex_rgba(0x0f172a, 0.06);
            theme.sidebar_accent = hex(0xffffff);
            theme.sidebar_accent_foreground = hex(0x181a1f);
            theme.title_bar = hex(0xf3f5f8);
            theme.title_bar_border = hex_rgba(0x0f172a, 0.06);
            theme.status_bar = hex(0xedf0f5);
            theme.status_bar_border = hex_rgba(0x0f172a, 0.07);
            theme.popover = hex(0xffffff);
            theme.popover_foreground = hex(0x181a1f);

            // Unified restrained Windows cobalt accent
            theme.primary = hex(LIGHT_PRIMARY);
            theme.primary_hover = hex(0x0052a0);
            theme.primary_active = hex(0x004485);
            theme.primary_foreground = hex(0xffffff);
            theme.button_primary = theme.primary;
            theme.button_primary_hover = hex(0x0052a0);
            theme.button_primary_active = hex(0x004485);
            theme.button_primary_foreground = hex(0xffffff);
            theme.button = hex(0xffffff);
            theme.button_hover = hex(0xf4f6fa);
            theme.button_active = hex(0xeaeef5);
            theme.button_foreground = hex(0x181a1f);
            theme.button_secondary = hex(0xffffff);
            theme.button_secondary_hover = hex(0xf4f6fa);
            theme.button_secondary_active = hex(0xeaeef5);
            theme.button_secondary_foreground = hex(0x181a1f);
            theme.accent = hex_rgba(0x005fb8, 0.09);
            theme.accent_foreground = hex(0x004c94);
            theme.switch = hex(0xd1d7e0);
            theme.switch_thumb = hex(0xffffff);

            // Tables & lists
            theme.table = hex(0xfcfdfe);
            theme.table_head = hex(0xf7f9fc);
            theme.table_head_foreground = hex(0x5f6672);
            theme.table_even = hex_rgba(0x0f172a, 0.018);
            theme.table_hover = hex_rgba(0x0f172a, 0.035);
            theme.table_active = hex_rgba(0x005fb8, 0.09);
            theme.table_active_border = hex_rgba(0x005fb8, 0.35);
            theme.table_row_border = hex_rgba(0x0f172a, 0.06);
            theme.colors.list = hex(0xfcfdfe);
            theme.list_head = hex(0xf7f9fc);
            theme.list_even = hex_rgba(0x0f172a, 0.018);
            theme.list_hover = hex_rgba(0x0f172a, 0.035);
            theme.list_active = hex_rgba(0x005fb8, 0.09);
            theme.list_active_border = hex_rgba(0x005fb8, 0.35);

            // Fixed semantic status tones (calm emerald, amber, crimson)
            theme.success = hex(0x15803d);
            theme.warning = hex(0xb45309);
            theme.danger = hex(0xc62828);

            // Multi-metric Argus chart series
            theme.chart_1 = hex(0x0070d1);
            theme.chart_2 = hex(0x7c5cff);
            theme.chart_3 = hex(0x16a34a);
            theme.chart_4 = hex(0xd97706);
            theme.chart_5 = hex(0xdc2626);
            theme.chart_grid = hex_rgba(0x0f172a, 0.07);
        }
    });
}

/// Applies one saved theme mode to the global component theme, then layers our
/// Argus-inspired Windows 11 palette on top.
pub fn apply_theme_mode(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    match mode {
        ThemeMode::System => Theme::sync_system_appearance(window, cx),
        ThemeMode::Light => Theme::change(ComponentThemeMode::Light, window, cx),
        ThemeMode::Dark => Theme::change(ComponentThemeMode::Dark, window, cx),
    }
    apply_palette(cx);
}

/// Converts one Windows `0xAARRGGBB` color to an opaque theme color.
///
/// The Windows accent is an interface color, so its alpha is dropped: a
/// translucent accent would make primary buttons unreadable.
pub fn accent_color_from_argb(argb: u32) -> Hsla {
    let channel = |shift: u32| ((argb >> shift) & 0xff) as f32 / 255.0;
    Hsla::from(Rgba {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    })
}

/// The current Windows accent color, when the DWM value is readable.
#[cfg(windows)]
pub fn system_accent_color() -> Option<Hsla> {
    use std::ffi::c_void;
    use std::iter::once;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let subkey: Vec<u16> = r"Software\Microsoft\Windows\DWM"
        .encode_utf16()
        .chain(once(0))
        .collect();
    let value_name: Vec<u16> = "ColorizationColor".encode_utf16().chain(once(0)).collect();
    let mut argb = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut argb as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    (result == ERROR_SUCCESS).then(|| accent_color_from_argb(argb))
}

#[cfg(not(windows))]
pub fn system_accent_color() -> Option<Hsla> {
    None
}

/// Applies one consistent snapshot at startup, import and each edit.
pub fn apply_appearance(config: &DesktopConfig, window: &mut Window, cx: &mut App) {
    apply_theme_mode(config.theme, Some(window), cx);
    appearance::apply(config, window, cx);
    apply_metrics(config, window, cx);
}

/// The saved auto-refresh interval in seconds; `Off` is 0.
pub fn auto_refresh_seconds(config: &DesktopConfig) -> u64 {
    config.settings.auto_refresh.seconds().max(0) as u64
}

/// Whether the saved motion choice allows functional transitions.
pub fn allows_motion(config: &DesktopConfig, system_allows: bool) -> bool {
    config.settings.reduced_motion.allows(system_allows)
}

#[derive(Clone, Copy)]
struct Metrics {
    base: gpui_kit::Pixels,
    compact: bool,
    scale: f32,
    motion: MotionPreference,
}
impl gpui_kit::Global for Metrics {}
pub fn apply_metrics(cfg: &DesktopConfig, window: &mut Window, cx: &mut App) {
    let base = cx
        .try_global::<Metrics>()
        .map(|m| m.base)
        .unwrap_or_else(|| Theme::global(cx).font_size);
    let scale = cfg.settings.zoom.percent() as f32 / 100.;
    cx.set_global(Metrics {
        base,
        compact: cfg.settings.compact,
        scale,
        motion: cfg.settings.reduced_motion,
    });
    Theme::update(cx, |theme| theme.font_size = base * scale);
    window.set_rem_size(base * scale);
    window.refresh();
}
pub fn metric(cx: &App, standard: f32, compact: f32) -> gpui_kit::Pixels {
    let Some(m) = cx.try_global::<Metrics>() else {
        return gpui_kit::px(standard);
    };
    gpui_kit::px(if m.compact { compact } else { standard }) * m.scale
}

pub(crate) fn motion_enabled(cx: &App) -> bool {
    !cx.reduce_motion()
        && !cx
            .try_global::<Metrics>()
            .is_some_and(|v| v.motion == MotionPreference::Reduced)
}

/// Functional transitions run only while a change is in progress.
pub fn progress(start: Option<std::time::Instant>, ms: u64, window: &mut Window, cx: &App) -> f32 {
    let Some(start) = start else { return 1. };
    if !motion_enabled(cx) {
        return 1.;
    }
    let t = (start.elapsed().as_secs_f32() * 1000. / ms as f32).min(1.);
    if t < 1. {
        window.request_animation_frame();
    }
    1. - (1. - t).powi(3)
}

pub fn highlight(
    id: gpui_kit::SharedString,
    value: &str,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let state = window.use_keyed_state(id, cx, |_, _| {
        (value.to_owned(), None::<std::time::Instant>)
    });
    if state.read(cx).0 != value {
        state.update(cx, |last, _| {
            *last = (value.to_owned(), Some(std::time::Instant::now()))
        });
    }
    progress(state.read(cx).1, 250, window, cx) < 1.
}

const LIGHT_PRIMARY: u32 = 0x005fb8;

pub(crate) const SWATCHES: [(&str, &str, u32); 9] = [
    ("ocean", "海蓝", LIGHT_PRIMARY),
    ("indigo", "靛蓝", 0x5a60c9),
    ("violet", "紫色", 0x8650c7),
    ("rose", "玫红", 0xcf307b),
    ("red", "朱红", 0xc73b44),
    ("honey", "琥珀", 0xc27c0e),
    ("leaf", "草绿", 0x32863e),
    ("teal", "青色", 0x008788),
    ("graphite", "石墨", 0x67787d),
];

fn blend(base: Hsla, tint: Hsla, t: f32) -> Hsla {
    let (a, b) = (Rgba::from(base), Rgba::from(tint));
    Hsla::from(Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: 1.,
    })
}
fn luminance(c: Hsla) -> f32 {
    let c = Rgba::from(c);
    let linear = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    linear(c.r) * 0.2126 + linear(c.g) * 0.7152 + linear(c.b) * 0.0722
}
fn ink(surface: Hsla) -> Hsla {
    if luminance(surface) > 0.179 {
        hex(0)
    } else {
        hex(0xffffff)
    }
}
fn legible(mut color: Hsla, background: Hsla) -> Hsla {
    let base = luminance(background);
    let target = if base < 0.179 { 1. } else { 0. };
    for _ in 0..100 {
        let value = luminance(color);
        if (value.max(base) + 0.05) / (value.min(base) + 0.05) >= 4.5 {
            break;
        }
        color.l = (color.l + if target > 0. { 0.01 } else { -0.01 }).clamp(0., 1.);
    }
    color
}

fn palette(theme: &mut Theme, config: &DesktopConfig, custom: Option<Hsla>) {
    let dark = theme.is_dark();
    let look = &config.settings.look;
    if dark && look.dark == DarkStyle::Black {
        theme.background = hex(0x101114);
        theme.secondary = hex(0x191b1f);
        theme.secondary_hover = hex(0x24272d);
        theme.secondary_active = hex(0x30333a);
        theme.muted = theme.secondary_hover;
        theme.button = hex(0x212327);
        theme.button_secondary = theme.button;
        theme.table = theme.secondary;
        theme.popover = hex(0x202227);
    }
    if let Some(color) = custom {
        let primary = legible(color, theme.secondary);
        let text = ink(primary);
        // Keep the same ink across pointer states. Move the background
        // toward the end opposite the ink to preserve contrast.
        let away = if text.l > 0.5 { hex(0) } else { hex(0xffffff) };
        let hover = blend(primary, away, 0.08);
        let down = blend(primary, away, 0.15);
        theme.primary = primary;
        theme.primary_hover = hover;
        theme.primary_active = down;
        theme.primary_foreground = text;
        theme.button_primary = primary;
        theme.button_primary_hover = hover;
        theme.button_primary_active = down;
        theme.button_primary_foreground = text;
        theme.switch_thumb = text;
        theme.accent = primary.opacity(if dark { 0.15 } else { 0.10 });
        theme.accent_foreground = primary;
    }
    let tint = match look.tint {
        BackgroundTint::Default => None,
        BackgroundTint::Accent => Some(theme.primary),
        BackgroundTint::Color(rgb) => Some(hex(rgb)),
        BackgroundTint::Paper => Some(hex(0xc49145)),
        BackgroundTint::White => None,
    };
    if let Some(tint) = tint {
        let amount = if dark { 0.115 } else { 0.085 };
        theme.background = blend(theme.background, tint, amount);
        theme.secondary = blend(theme.secondary, tint, amount * 0.35);
        theme.popover = blend(theme.popover, tint, amount * 0.4);
    }
    if !dark && look.tint == BackgroundTint::White {
        theme.background = hex(0xffffff);
    }
    theme.sidebar = theme.background;
}

pub(crate) fn wallpaper_ink(dark: bool) -> Hsla {
    hex(if dark { 0xc9ced8 } else { 0x363d48 })
}

fn default_muted_ink(dark: bool) -> Hsla {
    hex(if dark { 0x9aa1ad } else { 0x5f6672 })
}

#[cfg(test)]
pub(crate) fn worst_wallpaper_background(dark: bool, alpha: f32) -> Rgba {
    let base = if dark { 0x38393c } else { 0xdedfe1 };
    let tint = if dark { 0xffffff } else { 0x000000 };
    gpui_kit::rgb(base).blend(gpui_kit::Rgba {
        a: alpha,
        ..gpui_kit::rgb(tint)
    })
}

/// Accent preferences store RGB only. Flatten the picker's optional alpha
/// once against the card it is previewed on, before checking text contrast.
pub(crate) fn picker_rgb(value: Hsla, cx: &App) -> u32 {
    rgb(blend(panel_surface(cx), value, value.a.clamp(0., 1.)))
}

pub(crate) fn rgb(value: Hsla) -> u32 {
    let c = Rgba::from(value);
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    (byte(c.r) << 16) | (byte(c.g) << 8) | byte(c.b)
}

pub(crate) fn preview_colors(dark: bool, black: bool) -> (Hsla, Hsla, Hsla) {
    if !dark {
        (hex(0xf0f2f5), hex(0xffffff), hex(0x5a6370))
    } else if black {
        (hex(0x101114), hex(0x191b1f), hex(0xaaaaaf))
    } else {
        (hex(0x1c1d20), hex(0x292b30), hex(0xb8bec9))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_accents_work_on_light_and_dark_surfaces() {
        for bg in [0xfefefe, 0x222324, 0x191b1f] {
            for col in SWATCHES
                .iter()
                .map(|&(_, _, rgb)| rgb)
                .chain([0xffffff, 0x000000, 0xfffc1a, 0x787878])
            {
                let c = legible(hex(col), hex(bg));
                for other in [hex(bg), ink(c)] {
                    let (a, b) = (luminance(c), luminance(other));
                    assert!(
                        (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5,
                        "{bg:x} {col:x}"
                    );
                }
            }
        }
    }
}
