//! Apply preferences to fresh theme tokens. Repeated changes never mix in
//! a tint that was computed for the preceding palette.
use super::{default_muted_ink, hex, palette, system_accent_color, wallpaper_ink};
use crate::config::{AccentMode, DesktopConfig, Material};
use gpui_kit::component::Theme;
use gpui_kit::{App, Hsla, Window};

#[derive(Clone, Copy)]
struct Applied {
    material: Material,
}
impl gpui_kit::Global for Applied {}

// The card and foreground colors change only once when an actual decoded
// image appears or disappears, not on every slider frame.
struct Wallpaper(bool);
impl gpui_kit::Global for Wallpaper {}
fn has_wallpaper(cx: &App) -> bool {
    cx.try_global::<Wallpaper>().is_some_and(|v| v.0)
}
pub(crate) fn set_wallpaper(visible: bool, cx: &mut App) {
    if visible == has_wallpaper(cx) {
        return;
    }
    cx.set_global(Wallpaper(visible));
    Theme::update(cx, |theme| {
        theme.muted_foreground = if visible {
            wallpaper_ink(theme.is_dark())
        } else {
            default_muted_ink(theme.is_dark())
        };
    });
}
pub(crate) fn panel_surface(cx: &App) -> Hsla {
    let surface = Theme::global(cx).secondary;
    if has_wallpaper(cx) {
        surface.opacity(0.60)
    } else {
        surface
    }
}

pub(super) fn apply(config: &DesktopConfig, window: &mut Window, cx: &mut App) {
    let s = &config.settings;
    let custom = match s.accent {
        AccentMode::System => system_accent_color(),
        AccentMode::Unified => s.look.accent_rgb.map(hex),
    };
    let paper = has_wallpaper(cx) && !s.reduce_transparency;
    Theme::update(cx, |theme| {
        palette(theme, config, custom);
        if paper {
            theme.muted_foreground = wallpaper_ink(theme.is_dark());
        }
    });
    let material = if s.reduce_transparency {
        Material::Solid
    } else {
        s.look.material
    };
    let effective = if set_material(window, material) {
        material
    } else {
        Material::Solid
    };
    cx.set_global(Applied {
        material: effective,
    });
}

pub(super) fn effective(config: &DesktopConfig, cx: &App) -> Material {
    if config.settings.reduce_transparency {
        return Material::Solid;
    }
    cx.try_global::<Applied>()
        .map(|v| v.material)
        .unwrap_or(config.settings.look.material)
}

#[cfg(windows)]
fn set_material(window: &Window, material: Material) -> bool {
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TABBEDWINDOW,
        DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    };
    let Some(hwnd) = crate::instance::native_handle(window) else {
        return false;
    };
    let value = match material {
        Material::Mica => DWMSBT_MAINWINDOW,
        Material::MicaAlt => DWMSBT_TABBEDWINDOW,
        Material::Acrylic => DWMSBT_TRANSIENTWINDOW,
        Material::Solid => DWMSBT_NONE,
    };
    // Use one DWM attribute for all four choices, including removal. The
    // platform setter doesn't report unsupported Windows builds to the app.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            std::ptr::from_ref(&value).cast(),
            std::mem::size_of_val(&value) as u32,
        )
    }
    .is_ok()
}
#[cfg(not(windows))]
fn set_material(_window: &Window, _material: Material) -> bool {
    false
}
