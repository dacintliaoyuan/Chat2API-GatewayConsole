//! Windows 托盘入口，通过消息窗口将操作交给 GPUI 主线程。

#[cfg(windows)]
mod badge;

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicU8, Ordering};

    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, LoadIconW, PeekMessageW, PostMessageW, RegisterClassW,
        SetForegroundWindow, TrackPopupMenu, TranslateMessage, UnregisterClassW, MF_STRING, MSG,
        PM_REMOVE, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_APP, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
    };

    pub const SHOW: u8 = 1;
    pub const QUIT: u8 = 2;
    pub const MENU: u8 = 3;
    pub const COPY: u8 = 4;
    pub const COPY_V1: u8 = 5;
    pub const START: u8 = 6;
    pub const STOP: u8 = 7;
    pub const RESTART: u8 = 8;
    pub const LOGIN: u8 = 9;
    pub const SETTINGS: u8 = 10;

    pub static FLAG: AtomicU8 = AtomicU8::new(0);

    const TRAY_ID: u32 = 1;
    const TRAY_CALLBACK: u32 = WM_APP + 1;
    const ID_SHOW: usize = 1001;
    const ID_QUIT: usize = 1002;
    const CLASS_NAME: windows::core::PCWSTR = windows::core::w!("UmDesktopTrayWnd");

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_APP + 2 {
            FLAG.store(SHOW, Ordering::SeqCst);
            return LRESULT(0);
        }
        if message == TRAY_CALLBACK {
            match lparam.0 as u32 {
                WM_LBUTTONUP => FLAG.store(SHOW, Ordering::SeqCst),
                WM_RBUTTONUP => FLAG.store(MENU, Ordering::SeqCst),
                _ => {}
            }
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }

    pub struct Tray {
        hwnd: HWND,
        menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
        data: NOTIFYICONDATAW,
        normal: windows::Win32::UI::WindowsAndMessaging::HICON,
        warning: Option<super::badge::Badge>,
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn install() -> Result<Tray, String> {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)
                .map_err(|error| error.to_string())?
                .into();
            let icon = LoadIconW(Some(instance), crate::window_icon::APP_ICON)
                .map_err(|error| error.to_string())?;
            let wnd_class = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance,
                lpszClassName: CLASS_NAME,
                ..Default::default()
            };
            if RegisterClassW(&wnd_class) == 0 {
                return Err("RegisterClassW failed".to_string());
            }
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS_NAME,
                windows::core::w!("um-desktop-tray"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(windows::Win32::UI::WindowsAndMessaging::HWND_MESSAGE),
                None,
                Some(instance),
                None,
            )
            .map_err(|error| {
                let _ = UnregisterClassW(CLASS_NAME, Some(instance));
                error.to_string()
            })?;
            let menu = CreatePopupMenu().map_err(|error| {
                let _ = DestroyWindow(hwnd);
                let _ = UnregisterClassW(CLASS_NAME, Some(instance));
                error.to_string()
            })?;
            let mut data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: TRAY_ID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: TRAY_CALLBACK,
                hIcon: icon,
                ..Default::default()
            };
            let tip = wide("本机控制台");
            let length = tip.len().min(data.szTip.len());
            data.szTip[..length].copy_from_slice(&tip[..length]);
            let tray = Tray {
                hwnd,
                menu,
                data,
                normal: icon,
                warning: super::badge::Badge::new(icon),
            };
            if !Shell_NotifyIconW(NIM_ADD, &tray.data).as_bool() {
                return Err("Windows 暂未接受托盘图标".to_string());
            }
            Ok(tray)
        }
    }

    impl Tray {
        /// Pumps the tray window's messages and returns the pending command.
        pub fn pump(&self, running: bool, login: &str, needs_login: bool) -> Option<u8> {
            unsafe {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, Some(self.hwnd), 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                let flag = FLAG.swap(0, Ordering::SeqCst);
                match flag {
                    SHOW | QUIT => Some(flag),
                    MENU => {
                        use windows::Win32::UI::WindowsAndMessaging::{
                            DeleteMenu, MF_BYPOSITION, MF_DISABLED, MF_GRAYED, MF_SEPARATOR,
                        };
                        while DeleteMenu(self.menu, 0, MF_BYPOSITION).is_ok() {}
                        let state = format!(
                            "网关{} · {login}",
                            if running { "运行中" } else { "未就绪" }
                        );
                        let add = |id: usize, label: &str, enabled: bool| {
                            let flags = if label.is_empty() {
                                MF_SEPARATOR
                            } else if enabled {
                                MF_STRING
                            } else {
                                MF_DISABLED | MF_GRAYED
                            };
                            AppendMenuW(
                                self.menu,
                                flags,
                                id,
                                windows::core::PCWSTR(wide(label).as_ptr()),
                            )
                            .ok()
                        };
                        add(0, &state, false)?;
                        add(0, "", false)?;
                        add(ID_SHOW, "显示主窗口", true)?;
                        add(COPY as usize, "复制 API 地址", true)?;
                        add(COPY_V1 as usize, "复制 API 地址 (/v1)", true)?;
                        add(0, "", false)?;
                        add(START as usize, "启动网关", !running)?;
                        add(STOP as usize, "停止网关", running)?;
                        add(RESTART as usize, "重启网关", running)?;
                        if needs_login {
                            add(LOGIN as usize, "继续登录", running)?;
                        }
                        add(SETTINGS as usize, "设置", true)?;
                        add(0, "", false)?;
                        add(ID_QUIT, "退出并停止网关", true)?;
                        let mut point = POINT::default();
                        let _ = GetCursorPos(&mut point);
                        let _ = SetForegroundWindow(self.hwnd);
                        let command = TrackPopupMenu(
                            self.menu,
                            TPM_LEFTALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                            point.x,
                            point.y,
                            None,
                            self.hwnd,
                            None,
                        )
                        .0 as usize;
                        let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                        match command {
                            ID_SHOW => Some(SHOW),
                            ID_QUIT => Some(QUIT),
                            4..=10 => Some(command as u8),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
        }

        /// Explorer may have discarded the registration. Use the original
        /// window, ID, callback, tip and icon when registering it again.
        pub fn ensure(&self) -> bool {
            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &self.data).as_bool()
                    || Shell_NotifyIconW(NIM_ADD, &self.data).as_bool()
            }
        }

        pub fn set_tooltip(&mut self, text: &str, warning: bool) {
            self.data.hIcon = if warning {
                self.warning.as_ref().map_or(self.normal, |icon| icon.0)
            } else {
                self.normal
            };
            self.data.szTip.fill(0);
            let tip = wide(text);
            let length = tip.len().min(self.data.szTip.len() - 1);
            self.data.szTip[..length].copy_from_slice(&tip[..length]);
            // The independent tray health check handles a missing shell,
            // even when the gateway does not return a status.
            self.ensure();
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.data);
                let _ = DestroyMenu(self.menu);
                let _ = DestroyWindow(self.hwnd);
                if let Ok(instance) = GetModuleHandleW(None) {
                    let _ = UnregisterClassW(CLASS_NAME, Some(instance.into()));
                }
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{install, Tray, COPY, COPY_V1, LOGIN, QUIT, RESTART, SETTINGS, SHOW, START, STOP};

#[cfg(not(windows))]
pub const SHOW: u8 = 1;
#[cfg(not(windows))]
pub const QUIT: u8 = 2;

#[cfg(not(windows))]
pub struct Tray;

#[cfg(not(windows))]
pub fn install() -> Result<Tray, String> {
    Err("系统托盘只在 Windows 上提供".to_string())
}
