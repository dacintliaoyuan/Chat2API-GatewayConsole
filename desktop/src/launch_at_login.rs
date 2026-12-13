//! The per-user Windows login autostart entry (#175).
//!
//! The app registers one quoted command line under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, so starting with
//! Windows needs no elevation and stays scoped to the current user. Tests use a
//! fake [`LoginLaunch`] and never write the real registry.

use std::path::Path;

/// The per-user Run key. No machine-wide key is ever touched.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// The value name shown in Task Manager's startup tab.
pub const VALUE_NAME: &str = "Chat2API UmDesktop";

/// The quoted command line stored in the Run key.
///
/// The quote keeps an executable path with spaces in one argument.
pub fn command_line(exe: &Path) -> String {
    format!("\"{}\" --tray", exe.display())
}

/// The registry edge; the window tests inject a fake and never write the user's
/// real startup entries.
pub trait LoginLaunch: Send + Sync {
    fn is_enabled(&self) -> Result<bool, String>;
    fn set(&self, enabled: bool, exe: &Path) -> Result<(), String>;
}

/// The production implementation: one `REG_SZ` value under the current user's
/// Run key.
#[cfg(windows)]
pub struct WindowsLoginLaunch;

#[cfg(windows)]
impl LoginLaunch for WindowsLoginLaunch {
    fn is_enabled(&self) -> Result<bool, String> {
        windows_registry::value_exists(VALUE_NAME)
    }

    fn set(&self, enabled: bool, exe: &Path) -> Result<(), String> {
        if enabled {
            windows_registry::set_value(VALUE_NAME, &command_line(exe))
        } else {
            windows_registry::remove_value(VALUE_NAME)
        }
    }
}

#[cfg(not(windows))]
pub struct WindowsLoginLaunch;

#[cfg(not(windows))]
impl LoginLaunch for WindowsLoginLaunch {
    fn is_enabled(&self) -> Result<bool, String> {
        Err("开机自启只在 Windows 上可用".to_string())
    }

    fn set(&self, _enabled: bool, _exe: &Path) -> Result<(), String> {
        Err("开机自启只在 Windows 上可用".to_string())
    }
}

#[cfg(windows)]
mod windows_registry {
    use std::iter::once;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    use super::RUN_KEY;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(once(0)).collect()
    }

    pub fn value_exists(name: &str) -> Result<bool, String> {
        let key = wide(RUN_KEY);
        let value = wide(name);
        let mut handle = HKEY::default();
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                None,
                KEY_QUERY_VALUE,
                &mut handle,
            )
        };
        if opened == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if opened != ERROR_SUCCESS {
            return Err(format!("读取开机自启注册表项失败：错误码 {opened:?}"));
        }
        let mut size = 0u32;
        let queried = unsafe {
            RegQueryValueExW(
                handle,
                PCWSTR(value.as_ptr()),
                None,
                None,
                None,
                Some(&mut size),
            )
        };
        let _ = unsafe { RegCloseKey(handle) };
        match queried {
            ERROR_SUCCESS => Ok(size > 0),
            ERROR_FILE_NOT_FOUND => Ok(false),
            other => Err(format!("读取开机自启项失败：错误码 {other:?}")),
        }
    }

    pub fn set_value(name: &str, command: &str) -> Result<(), String> {
        let key = wide(RUN_KEY);
        let value = wide(name);
        let mut handle = HKEY::default();
        let created = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut handle,
                None,
            )
        };
        if created != ERROR_SUCCESS {
            return Err(format!("打开开机自启注册表项失败：错误码 {created:?}"));
        }
        let data: Vec<u16> = command.encode_utf16().chain(once(0)).collect();
        let bytes = unsafe {
            std::slice::from_raw_parts(
                data.as_ptr().cast::<u8>(),
                data.len() * std::mem::size_of::<u16>(),
            )
        };
        let written =
            unsafe { RegSetValueExW(handle, PCWSTR(value.as_ptr()), None, REG_SZ, Some(bytes)) };
        let _ = unsafe { RegCloseKey(handle) };
        if written != ERROR_SUCCESS {
            return Err(format!("写入开机自启项失败：错误码 {written:?}"));
        }
        Ok(())
    }

    pub fn remove_value(name: &str) -> Result<(), String> {
        let key = wide(RUN_KEY);
        let value = wide(name);
        let mut handle = HKEY::default();
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                None,
                KEY_SET_VALUE,
                &mut handle,
            )
        };
        if opened == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if opened != ERROR_SUCCESS {
            return Err(format!("打开开机自启注册表项失败：错误码 {opened:?}"));
        }
        let removed = unsafe { RegDeleteValueW(handle, PCWSTR(value.as_ptr())) };
        let _ = unsafe { RegCloseKey(handle) };
        match removed {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            other => Err(format!("删除开机自启项失败：错误码 {other:?}")),
        }
    }
}
