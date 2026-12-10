//! Console appearance: system-following theme, Mica or opaque fallback, and the
//! saved sidebar/auto-refresh defaults.

use gpui_kit::component::{Theme, ThemeColor, ThemeMode as ComponentThemeMode};
use gpui_kit::{App, Hsla, Window, WindowBackgroundAppearance};

use crate::config::{AutoRefresh, DesktopConfig, MotionPreference, SidebarMode, ThemeMode};

/// Expanded rail width, kept in step with the old Slint shell (#148).
pub const SIDEBAR_EXPANDED_WIDTH: f32 = 196.;
/// Icon-only rail width, kept in step with the old Slint shell (#148).
pub const SIDEBAR_ICON_WIDTH: f32 = 84.;
/// Below this width the rail always uses icons only.
pub const SIDEBAR_COLLAPSE_WIDTH: f32 = 800.;

/// The saved appearance choices the shell consumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppearanceSettings {
    pub theme: ThemeMode,
    pub sidebar: SidebarMode,
    pub reduced_motion: MotionPreference,
    pub reduce_transparency: bool,
    pub auto_refresh: AutoRefresh,
}

impl AppearanceSettings {
    pub fn from_config(config: &DesktopConfig) -> Self {
        Self {
            theme: config.theme,
            sidebar: config.settings.sidebar,
            reduced_motion: config.settings.reduced_motion,
            reduce_transparency: config.settings.reduce_transparency,
            auto_refresh: config.settings.auto_refresh,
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

/// Applies the saved theme and window backdrop.
pub fn apply_appearance(config: &DesktopConfig, window: &mut Window, cx: &mut App) {
    apply_theme_mode(config.theme, Some(window), cx);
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
