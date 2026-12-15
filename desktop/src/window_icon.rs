//! Applies the executable's embedded icon to the GPUI window and tray.

#[cfg(windows)]
pub const APP_ICON: windows::core::PCWSTR = windows::core::PCWSTR(101usize as *const u16);

#[cfg(windows)]
pub fn apply(window: &gpui_kit::Window) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, WM_SETICON,
    };

    unsafe {
        let Some(hwnd) = crate::instance::native_handle(window) else {
            return;
        };
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        for (kind, size) in [(ICON_SMALL, 16), (ICON_BIG, 32)] {
            if let Ok(icon) =
                LoadImageW(Some(module.into()), APP_ICON, IMAGE_ICON, size, size, LR_SHARED)
            {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
        }
    }
}

#[cfg(not(windows))]
pub fn apply(_window: &gpui_kit::Window) {}
