//! Console appearance: system-following theme, Mica or opaque fallback, and the
//! saved sidebar/auto-refresh defaults.

use gpui_kit::component::{Theme, ThemeColor, ThemeMode as ComponentThemeMode};
use gpui_kit::{App, Hsla, Rgba, Window, WindowBackgroundAppearance};

use crate::config::{
    AccentMode, AutoRefresh, DesktopConfig, MotionPreference, SidebarMode, ThemeMode,
};
use crate::overview::Tone;

/// Expanded rail width, kept in step with the old Slint shell (#148).
pub const SIDEBAR_EXPANDED_WIDTH: f32 = 196.;
/// Icon-only rail width, kept in step with the old Slint shell (#148).
pub const SIDEBAR_ICON_WIDTH: f32 = 84.;
/// Below this width the rail always uses icons only.
pub const SIDEBAR_COLLAPSE_WIDTH: f32 = 800.;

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
        ThemeMode::Dark => ThemeColor::dark().background,
        ThemeMode::Light | ThemeMode::System => ThemeColor::light().background,
    };
    if config.settings.reduce_transparency {
        base
    } else {
        base.opacity(0.45)
    }
}

/// The current-theme surface used by the title bar, sidebar and content root.
pub fn shell_surface(config: &DesktopConfig, cx: &App) -> Hsla {
    let base = Theme::global(cx).background;
    if config.settings.reduce_transparency {
        base
    } else {
        base.opacity(0.45)
    }
}

/// Applies one saved theme mode to the global component theme.
pub fn apply_theme_mode(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    match mode {
        ThemeMode::System => Theme::sync_system_appearance(window, cx),
        ThemeMode::Light => Theme::change(ComponentThemeMode::Light, window, cx),
        ThemeMode::Dark => Theme::change(ComponentThemeMode::Dark, window, cx),
    }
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
/// `Unified` reloads the current theme's restrained accent; `System` replaces
/// the primary and accent colors with the Windows accent when it is available.
pub fn apply_accent_mode(mode: AccentMode, window: Option<&mut Window>, cx: &mut App) {
    match mode {
        AccentMode::Unified => {
            let current = Theme::global(cx).mode;
            Theme::change(current, window, cx);
        }
        AccentMode::System => {
            if let Some(color) = system_accent_color() {
                Theme::update(cx, |theme| {
                    theme.primary = color;
                    theme.primary_hover = color;
                    theme.primary_active = color;
                    theme.accent = color;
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
