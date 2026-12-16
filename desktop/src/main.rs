#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! GPUI entry for the local console desktop app (#169).
//!
//! The process keeps the existing single-instance mutex, saved settings and
//! gateway supervisor, then opens one GPUI window with the custom title bar and
//! the six-page shell. Closing the window hides it to the tray; the tray's
//! 「退出 App」 stops this instance's gateway before quitting.

#[cfg(windows)]
use std::path::PathBuf;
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
fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(windows)]
fn gateway_bin_override() -> Option<PathBuf> {
    std::env::var_os(gateway::GATEWAY_BIN_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(windows)]
fn load_config() -> (DesktopConfig, Option<PathBuf>) {
    let config_path = config::default_config_path();
    let (loaded, warnings) = match &config_path {
        Ok(path) => {
            let (outcome, warnings) = config::load_from_with_warnings(path);
            let loaded = match outcome {
                ConfigLoadOutcome::Missing => {
                    use um_desktop::launch_at_login::{LoginLaunch, WindowsLoginLaunch};
                    let mut config = DesktopConfig::default();
                    if gateway_bin_override().is_none() {
                        let result =
                            std::env::current_exe()
                                .map_err(|e| e.to_string())
                                .and_then(|exe| {
                                    WindowsLoginLaunch.set(true, &exe)?;
                                    config::apply_launch_at_login(Some(path), &mut config, true)
                                });
                        if let Err(e) = result {
                            eprintln!("um-desktop: 注册或保存自启配置失败：{e}");
                        }
                    }
                    config
                }
                ConfigLoadOutcome::Loaded(config) => config,
                ConfigLoadOutcome::Invalid(reason) => {
                    eprintln!("um-desktop: 配置不可用：{reason}；使用默认端口 7999");
                    DesktopConfig::default()
                }
            };
            (loaded, warnings)
        }
        Err(reason) => {
            eprintln!("um-desktop: {reason}；使用默认端口 7999");
            (DesktopConfig::default(), Vec::new())
        }
    };
    for warning in warnings {
        eprintln!("um-desktop: 设置已回默认：{warning}");
    }
    (loaded, config_path.ok())
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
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
            return Err(Box::new(std::io::Error::other(format!(
                "um-desktop: 单实例不可用：{reason}"
            ))));
        }
    };

    let (loaded_config, config_path) = load_config();
    let app_data_root = config_path
        .as_ref()
        .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
        .unwrap_or_else(app_dir);
    let paths = InstancePaths::under(&app_data_root);
    let credentials_path = account::credentials_path(&app_data_root);
    let saved_credentials = account::load_from(&credentials_path);

    let app_dir = app_dir();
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
        config_path.clone(),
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
        let status = Arc::clone(&services.gateway);
        let paths = paths.clone();
        let capture_startup = Arc::clone(&services.capture_startup);
        let settings_path = config_path.clone();
        let hours = loaded_config.retention.content_capture_hours;
        let base_url = paths.base_url(loaded_config.model_api_port);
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
                *status
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
                gateway::bump_status_revision(&next_base_url);
                services.bump_refresh();
                if attached {
                    match gateway::load_control_token(&paths.control_token) {
                        Ok(token) => {
                            let client = CaptureClient::new(base_url, token);
                            let valid = settings_path
                                .as_deref()
                                .is_some_and(|path| config::write_blocker(path).is_none());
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
            cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台");
            let tray = tray::install();
            let silent = tray.is_ok() && std::env::args_os().any(|arg| arg == "--tray");
            let bounds = Bounds::centered(None, size(px(1060.), px(720.)), cx);
            let options = WindowOptions {
                show: !silent,
                focus: !silent,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(540.), px(420.))),
                window_background,
                app_id: Some("Chat2API.UmDesktop".into()),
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
                        app.update(cx, |app, cx| app.attach_tray(tray, silent, cx));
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
