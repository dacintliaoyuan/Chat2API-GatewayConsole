#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! GPUI entry for the local console desktop app (#169).
//!
//! The process keeps the existing single-instance mutex, saved settings and
//! gateway supervisor, then opens one GPUI window with the custom title bar and
//! the six-page shell. Closing the window hides it to the tray; the tray's
//! 「退出 App」 stops this instance's gateway before quitting.

#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use std::time::Duration;

#[cfg(windows)]
use gpui_kit::component::TitleBar;
#[cfg(windows)]
use gpui_kit::prelude::*;
#[cfg(windows)]
use gpui_kit::{px, size, Bounds, TitlebarOptions, WindowBounds, WindowOptions};
#[cfg(windows)]
use um_desktop::account::{self, LoadOutcome};
#[cfg(windows)]
use um_desktop::app::services::Services;
#[cfg(windows)]
use um_desktop::app::{theme, ConsoleApp};
use um_desktop::capture::{CaptureClient, CaptureStartup};
#[cfg(windows)]
use um_desktop::config::{self, DesktopConfig, LoadOutcome as ConfigLoadOutcome};
#[cfg(windows)]
use um_desktop::gateway::{
    self, resolve_gateway_binary, GatewayState, GatewayStatus, GatewaySupervisor, HttpGateway,
    InstancePaths, Ownership, SystemLauncher, ThreadSleeper,
};
#[cfg(windows)]
use um_desktop::instance::{self, InstanceError};
#[cfg(windows)]
use um_desktop::retention::RetentionCategory;
#[cfg(windows)]
use um_desktop::{tray, window_icon};

#[cfg(windows)]
fn app_dir(exe: &Path) -> Result<PathBuf, String> {
    exe.parent()
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or_else(|| "当前程序路径缺少所在目录，无法定位 um-gateway.exe".to_string())
}

#[cfg(windows)]
fn gateway_bin_override() -> Option<PathBuf> {
    std::env::var_os(gateway::GATEWAY_BIN_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(windows)]
fn load_config(path: &Path) -> DesktopConfig {
    let (outcome, warnings) = config::load_from_with_warnings(path);
    let loaded = match outcome {
        ConfigLoadOutcome::Missing => DesktopConfig::default(),
        ConfigLoadOutcome::Loaded(config) => config,
        ConfigLoadOutcome::Invalid(reason) => {
            eprintln!("um-desktop: 配置不可用：{reason}；使用默认端口 7999");
            DesktopConfig::default()
        }
    };
    for warning in warnings {
        eprintln!("um-desktop: 设置已回默认：{warning}");
    }
    loaded
}

#[cfg(windows)]
fn startup_error(reason: String) -> std::io::Error {
    // A release build has no console and no window yet.
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let message = HSTRING::from(reason.as_str());
    // SAFETY: Both strings remain valid during this synchronous call.
    unsafe {
        let _ = MessageBoxW(None, &message, w!("UM2API 无法启动"), MB_ICONERROR | MB_OK);
    }
    std::io::Error::other(reason)
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use um_desktop::updates::handoff::{self, Launch};
    let update_notice = match handoff::entry().map_err(|e| startup_error(e.to_owned()))? {
        Launch::Finished => return Ok(()),
        Launch::Desktop(message) => message,
    };
    let _guard = match instance::open_or_activate(
        instance::APP_MUTEX,
        &instance::Win32Window::new(instance::WINDOW_TITLE),
    ) {
        Ok(guard) => guard,
        Err(InstanceError::AlreadyRunning { activated }) => {
            if !activated {
                eprintln!("um-desktop: 已有实例在运行，但无法激活它的窗口");
            }
            return Ok(());
        }
        Err(InstanceError::Unsupported(reason)) => {
            return Err(startup_error(format!("单实例不可用：{reason}")).into());
        }
    };

    let exe = std::env::current_exe()
        .map_err(|error| startup_error(format!("无法定位当前程序：{error}")))?;
    let app_dir = app_dir(&exe).map_err(startup_error)?;
    let local_app_data = std::env::var_os("LOCALAPPDATA");
    let data_location =
        config::prepare_data_location(&exe, local_app_data.as_deref()).map_err(startup_error)?;
    let app_data_root = data_location.app_data_root;
    let config_path = data_location.config_path;

    let loaded_config = load_config(&config_path);
    let paths = InstancePaths::under(&app_data_root);
    let credentials_path = account::credentials_path(&app_data_root);
    let saved_credentials = account::load_from(&credentials_path);

    let program = resolve_gateway_binary(gateway_bin_override(), &app_dir);
    let mut supervisor = GatewaySupervisor::new(
        loaded_config.model_api_port,
        paths.clone(),
        program,
        Arc::new(HttpGateway::new()),
        Box::new(SystemLauncher),
        Box::new(ThreadSleeper),
    );
    let resolver_dir = app_dir;
    supervisor.set_program_resolver(move || {
        resolve_gateway_binary(gateway_bin_override(), &resolver_dir)
    });
    supervisor.set_limits(loaded_config.settings.gateway_limits);
    supervisor.set_capture_retention_hours(loaded_config.retention.content_capture_hours);
    if let LoadOutcome::Loaded(credentials) = &saved_credentials {
        supervisor.set_credentials(Some(credentials.clone()));
    }
    let supervisor = Arc::new(Mutex::new(Some(supervisor)));
    let gateway_status = Arc::new(Mutex::new(GatewayStatus {
        state: GatewayState::Starting,
        port: loaded_config.model_api_port,
        base_url: paths.base_url(loaded_config.model_api_port),
        supervision_log: paths.supervision_log.clone(),
    }));
    let capture_startup = Arc::new(CaptureStartup::new());
    let services = Arc::new(Services::new_with_capture_startup(
        paths.clone(),
        Some(config_path.clone()),
        loaded_config.clone(),
        saved_credentials,
        Arc::clone(&gateway_status),
        Arc::clone(&supervisor),
        Arc::clone(&capture_startup),
    ));

    // The supervisor start waits for /health, so it stays off the UI thread.
    {
        let services = Arc::clone(&services);
        let supervisor = Arc::clone(&services.supervisor);
        let paths = paths.clone();
        let capture_startup = Arc::clone(&services.capture_startup);
        let settings_path = config_path;
        let hours = loaded_config.retention.content_capture_hours;
        std::thread::spawn(move || {
            // Keep the startup check ordered with later port or retention changes.
            let mut guard = supervisor.lock().unwrap_or_else(|p| p.into_inner());
            let next = guard
                .as_mut()
                .map(|supervisor| supervisor.start_or_attach());
            if let Some(next) = next {
                let attached = matches!(
                    next.state,
                    GatewayState::Running {
                        ownership: Ownership::Attached
                    }
                );
                let next_base_url = next.base_url.clone();
                services.publish_gateway_status(next);
                if attached {
                    match gateway::load_control_token(&paths.control_token) {
                        Ok(token) => {
                            let client = CaptureClient::new(next_base_url, token);
                            let valid = config::write_blocker(&settings_path).is_none();
                            client
                                .reconcile_with_retention(&capture_startup, valid.then_some(hours));
                        }
                        Err(reason) => capture_startup.mark_unknown(reason),
                    }
                }
            }
        });
    }

    {
        let retention = Arc::clone(&services);
        std::thread::spawn(move || {
            if let Err(error) = retention.cleanup_retention_at(
                chrono::Utc::now().timestamp_millis(),
                &RetentionCategory::ALL,
                false,
            ) {
                eprintln!("um-desktop: 启动自动清理失败：{error}");
            }
        });
    }

    let window_background = theme::window_background(loaded_config.settings.reduce_transparency);
    let services = Arc::clone(&services);

    gpui_kit::application()
        .with_assets(um_desktop::app::components::DesktopIcons)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_app_identity(instance::APP_ID, instance::WINDOW_TITLE);
            let tray = tray::install();
            let silent = tray.is_ok() && std::env::args_os().any(|arg| arg == "--tray");
            let bounds = Bounds::centered(None, size(px(1060.), px(720.)), cx);
            let options = WindowOptions {
                show: !silent,
                focus: !silent,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(540.), px(420.))),
                window_background,
                app_id: Some(instance::APP_ID.into()),
                titlebar: Some(TitlebarOptions {
                    title: Some(instance::WINDOW_TITLE.into()),
                    ..TitleBar::title_bar_options()
                }),
                ..TitleBar::window_options()
            };
            let open = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| ConsoleApp::new(window, cx, services.clone()))
            });
            cx.spawn(async move |cx| {
                match open.await {
                    Ok((handle, app)) => {
                        app.update(cx, |app, cx| {
                            app.attach_tray(tray, silent, cx);
                            if let Some(message) = update_notice {
                                app.show_update_notice(message, cx);
                            }
                        });
                        // The native window exists after the open task
                        // resolves; replace the class icon once. GPUI has no
                        // window-created callback, so this waits for the first
                        // frame to finish instead of changing the behavior.
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        let _ = handle.update(cx, |_, window, _| window_icon::apply(window));
                    }
                    Err(error) => eprintln!("um-desktop: 打开窗口失败：{error}"),
                }
            })
            .detach();
        });
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("um-desktop: 桌面版只在 Windows 上提供");
}
