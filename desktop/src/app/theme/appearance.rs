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

// Foreground contrast changes only once when an actual decoded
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
    Theme::global(cx).secondary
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
        .filter(|&v| v == config.settings.look.material)
        .unwrap_or(Material::Solid)
}

#[cfg(windows)]
fn set_material(window: &Window, material: Material) -> bool {
    use gpui_kit::WindowBackgroundAppearance;
    use windows::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE,
        DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    };
    let Some(hwnd) = crate::instance::native_handle(window) else {
        return false;
    };
    let (value, renderer) = match material {
        Material::Mica => (DWMSBT_MAINWINDOW, WindowBackgroundAppearance::MicaBackdrop),
        Material::MicaAlt => (
            DWMSBT_TABBEDWINDOW,
            WindowBackgroundAppearance::MicaAltBackdrop,
        ),
        Material::Acrylic => (DWMSBT_TRANSIENTWINDOW, WindowBackgroundAppearance::Blurred),
        Material::Solid => (DWMSBT_NONE, WindowBackgroundAppearance::Opaque),
    };
    // Keep GPUI's compositor in sync even when the window started opaque.
    // Its setter cannot tell us whether Windows accepted the requested backdrop.
    window.set_background_appearance(renderer);
    let mut actual = DWMSBT_NONE;
    let size = std::mem::size_of_val(&value) as u32;
    // SAFETY: the native handle belongs to this live window. Both pointers
    // refer to a DWM_SYSTEMBACKDROP_TYPE for the duration of the call.
    let confirmed = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            std::ptr::from_ref(&value).cast(),
            size,
        )
        .and_then(|()| {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                std::ptr::from_mut(&mut actual).cast(),
                size,
            )
        })
        .is_ok()
            && actual == value
    };
    if !confirmed {
        window.set_background_appearance(WindowBackgroundAppearance::Opaque);
    }
    confirmed
}
#[cfg(not(windows))]
fn set_material(_window: &Window, _material: Material) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn wallpaper_never_makes_the_card_surface_translucent(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let initial = panel_surface(cx);
            set_wallpaper(true, cx);
            assert_eq!(panel_surface(cx), initial);
            assert_eq!(panel_surface(cx).a, 1.);
            set_wallpaper(false, cx);
            assert_eq!(panel_surface(cx), initial);
        });
    }

    #[gpui_kit::test]
    fn a_requested_material_needs_confirmation_before_the_shell_loses_opacity(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let mut cfg = DesktopConfig::default();
            for material in [Material::Mica, Material::MicaAlt, Material::Acrylic] {
                cfg.settings.look.material = material;
                assert_eq!(effective(&cfg, cx), Material::Solid);
                assert_eq!(super::super::shell_surface(&cfg, cx).a, 1.);
            }
            cx.set_global(Applied {
                material: Material::Acrylic,
            });
            assert_eq!(effective(&cfg, cx), Material::Acrylic);
            cfg.settings.look.material = Material::Solid;
            assert_eq!(effective(&cfg, cx), Material::Solid);
            cfg.settings.look.material = Material::Acrylic;
            cfg.settings.reduce_transparency = true;
            assert_eq!(effective(&cfg, cx), Material::Solid);
            assert_eq!(super::super::shell_surface(&cfg, cx).a, 1.);
        });
    }
}
