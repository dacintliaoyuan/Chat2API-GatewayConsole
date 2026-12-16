//! Console appearance: Argus-inspired Windows 11 Fluent palette, system-following
//! theme, Mica or opaque fallback, and the saved sidebar/auto-refresh defaults.

use gpui_kit::component::{Theme, ThemeMode as ComponentThemeMode};
use gpui_kit::{App, Hsla, Rgba, Window, WindowBackgroundAppearance};

use crate::config::{
    AccentMode, AutoRefresh, DesktopConfig, MotionPreference, SidebarMode, ThemeMode,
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

/// The model ordinal is independent of volume rank and legend visibility.
/// On dark panels, constrain the bright greens and yellows in particular.
/// The grouped remainder always uses the request chart's violet.
pub(crate) fn model_color(theme: &Theme, index: Option<usize>) -> Hsla {
    let Some(index) = index else {
        return theme.chart_2;
    };
    const DARK: [u32; 10] = [
        0x5280d2, 0x42a581, 0xd67858, 0x9c6acd, 0xd95988, 0x3aa6b2, 0xcb9040, 0x657fd8, 0xc169ad,
        0x83a64e,
    ];
    const HUES: [f32; 10] = [222., 162., 22., 277., 334., 190., 37., 240., 303., 95.];
    if theme.is_dark() {
        if index < DARK.len() {
            return hex(DARK[index]);
        }
        // Changing hue at fixed HSL lightness can turn a muted tone into
        // luminous yellow. Interpolate adjacent, measured swatches instead.
        const WHEEL: [usize; 10] = [2, 6, 9, 1, 5, 0, 7, 3, 8, 4];
        let pos = (index as f32 * 0.381966).fract() * WHEEL.len() as f32;
        let slot = pos.floor() as usize;
        let tone = |n: usize| gpui_kit::Rgba::from(hex(DARK[WHEEL[n % WHEEL.len()]]));
        return tone(slot).blend(tone(slot + 1).opacity(pos.fract())).into();
    }
    let mut color = {
        let hue = HUES[index % HUES.len()];
        gpui_kit::hsla(
            hue / 360.,
            0.86,
            if (40. ..=195.).contains(&hue) {
                0.34
            } else {
                0.49
            },
            1.,
        )
    };
    if index >= HUES.len() {
        color.h = (color.h + (index / HUES.len()) as f32 * 0.381966).fract();
    }
    color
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
    if config.settings.reduce_transparency {
        base
    } else if Theme::global(cx).is_dark() {
        base.opacity(0.68)
    } else {
        base.opacity(0.62)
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
            theme.primary = hex(0x005fb8);
            theme.primary_hover = hex(0x0052a0);
            theme.primary_active = hex(0x004485);
            theme.primary_foreground = hex(0xffffff);
            theme.button_primary = hex(0x005fb8);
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

/// Applies the saved accent choice.
///
/// `Unified` reloads the current theme's restrained cobalt accent; `System`
/// replaces the primary and accent colors with the Windows accent when readable.
pub fn apply_accent_mode(mode: AccentMode, window: Option<&mut Window>, cx: &mut App) {
    match mode {
        AccentMode::Unified => {
            let current = Theme::global(cx).mode;
            Theme::change(current, window, cx);
            apply_palette(cx);
        }
        AccentMode::System => {
            apply_palette(cx);
            if let Some(color) = system_accent_color() {
                Theme::update(cx, |theme| {
                    theme.primary = color;
                    theme.primary_hover = color;
                    theme.primary_active = color;
                    theme.button_primary = color;
                    theme.button_primary_hover = color;
                    theme.button_primary_active = color;
                    theme.accent = color.opacity(if theme.is_dark() { 0.16 } else { 0.10 });
                });
            }
        }
    }
}

/// Applies the saved theme and window backdrop.
pub fn apply_appearance(config: &DesktopConfig, window: &mut Window, cx: &mut App) {
    apply_theme_mode(config.theme, Some(window), cx);
    if config.settings.accent == AccentMode::System {
        apply_accent_mode(config.settings.accent, Some(window), cx);
    }
    apply_metrics(config, window, cx);
    window.set_background_appearance(window_background(config.settings.reduce_transparency));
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
