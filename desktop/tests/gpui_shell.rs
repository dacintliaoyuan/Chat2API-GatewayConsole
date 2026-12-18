//! Window-level tests for the GPUI Kit console base (#169).

#[path = "common/account_dialog.rs"]
mod account_dialog;
mod common;
#[path = "common/import_live.rs"]
mod import_live;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::component::Theme;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Context, Entity, Pixels, Size, TestAppContext,
    VisualTestContext, Window, WindowAppearance, WindowBackgroundAppearance,
};

use um_desktop::account::LoadOutcome;
use um_desktop::app::pages::Page;
use um_desktop::app::services::Services;
use um_desktop::app::theme::{self, shell_background, window_background};
use um_desktop::app::ConsoleApp;
use um_desktop::config::{DesktopConfig, Settings, ThemeMode};
use um_desktop::gateway::{GatewayState, GatewayStatus, InstancePaths, Ownership};
use um_desktop::shell::{ShellAction, ShellEvent};

fn services(dir: &TempDir, credentials: LoadOutcome) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let status = GatewayStatus {
        state: GatewayState::Stopped,
        port: 7999,
        base_url: paths.base_url(7999),
        supervision_log: paths.supervision_log.clone(),
    };
    let services = Arc::new(Services::new(
        paths,
        Some(dir.path().join("desktop.json")),
        DesktopConfig {
            intro_dismissed: true,
            ..DesktopConfig::default()
        },
        credentials,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ));
    // 不向任何运行中的网关探测。
    services.set_port(0);
    services
}

fn services_with_sidebar(dir: &TempDir, sidebar: um_desktop::config::SidebarMode) -> Arc<Services> {
    services_with_settings(
        dir,
        Settings {
            sidebar,
            ..Settings::default()
        },
    )
}

fn services_with_settings(dir: &TempDir, settings: Settings) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let status = GatewayStatus {
        state: GatewayState::Stopped,
        port: 7999,
        base_url: paths.base_url(7999),
        supervision_log: paths.supervision_log.clone(),
    };
    let services = Arc::new(Services::new(
        paths,
        Some(dir.path().join("desktop.json")),
        DesktopConfig {
            intro_dismissed: true,
            settings,
            ..DesktopConfig::default()
        },
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ));
    services.set_port(0);
    services
}

fn running_status(services: &Services, port: u16) -> GatewayStatus {
    GatewayStatus {
        state: GatewayState::Running {
            ownership: Ownership::Managed,
        },
        port,
        base_url: services.paths.base_url(port),
        supervision_log: services.paths.supervision_log.clone(),
    }
}

fn write_control_token(services: &Services) {
    services.paths.ensure_dirs().expect("instance directories");
    std::fs::write(
        &services.paths.control_token,
        format!("{}\n", "a".repeat(64)),
    )
    .expect("fixture control token");
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("ephemeral fixture port");
    listener.local_addr().expect("fixture address").port()
}

struct PollGateway {
    addr: SocketAddr,
    responded: Arc<AtomicBool>,
    restarted: Arc<AtomicBool>,
    requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    accept: Option<std::thread::JoinHandle<()>>,
}

impl PollGateway {
    fn start(
        services: Arc<Services>,
        auth_body: serde_json::Value,
        restart_same_port: bool,
    ) -> Self {
        Self::start_sequence(services, vec![(auth_body, restart_same_port)])
    }

    fn start_sequence(services: Arc<Services>, responses: Vec<(serde_json::Value, bool)>) -> Self {
        Self::start_with_responses(services, responses, false)
    }

    fn start_failing_auth(services: Arc<Services>) -> Self {
        Self::start_with_responses(services, Vec::new(), true)
    }

    fn start_with_responses(
        services: Arc<Services>,
        responses: Vec<(serde_json::Value, bool)>,
        fail_auth: bool,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind poll gateway");
        let addr = listener.local_addr().expect("poll gateway address");
        let port = addr.port();
        let responded = Arc::new(AtomicBool::new(false));
        let restarted = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let responses = Arc::new(Mutex::new(responses));
        let accept = {
            let stop = Arc::clone(&stop);
            let responded = Arc::clone(&responded);
            let restarted = Arc::clone(&restarted);
            let requests = Arc::clone(&requests);
            let services = Arc::clone(&services);
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            let responded = Arc::clone(&responded);
                            let restarted = Arc::clone(&restarted);
                            let requests = Arc::clone(&requests);
                            let services = Arc::clone(&services);
                            let responses = Arc::clone(&responses);
                            std::thread::spawn(move || {
                                let mut buffer = Vec::new();
                                let mut chunk = [0u8; 1024];
                                while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                    match stream.read(&mut chunk) {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                                    }
                                }
                                let request = String::from_utf8_lossy(&buffer);
                                let line = request.lines().next().unwrap_or_default();
                                if line.starts_with("GET /admin/auth/status ") {
                                    if fail_auth {
                                        respond_json(
                                            &mut stream,
                                            "500 Internal Server Error",
                                            r#"{"error":"synthetic auth failure"}"#,
                                        );
                                        responded.store(true, Ordering::SeqCst);
                                        requests.fetch_add(1, Ordering::SeqCst);
                                        return;
                                    }
                                    let (auth_body, restart_same_port) = {
                                        let mut responses = responses.lock().unwrap();
                                        if responses.len() > 1 {
                                            responses.remove(0)
                                        } else {
                                            responses[0].clone()
                                        }
                                    };
                                    if restart_same_port {
                                        services.publish_gateway_status(running_status(
                                            &services, port,
                                        ));
                                        restarted.store(true, Ordering::SeqCst);
                                    }
                                    respond_json(&mut stream, "200 OK", &auth_body.to_string());
                                    responded.store(true, Ordering::SeqCst);
                                    requests.fetch_add(1, Ordering::SeqCst);
                                } else if line.starts_with("GET /health ") {
                                    respond_poll_health(&mut stream, &request);
                                } else {
                                    respond_json(&mut stream, "404 Not Found", "{}");
                                }
                            });
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            addr,
            responded,
            restarted,
            requests,
            stop,
            accept: Some(accept),
        }
    }

    fn responded(&self) -> bool {
        self.responded.load(Ordering::SeqCst)
    }

    fn restarted(&self) -> bool {
        self.restarted.load(Ordering::SeqCst)
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for PollGateway {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

struct DelayedPollGateway {
    addr: SocketAddr,
    seen: Arc<AtomicBool>,
    responded: Arc<AtomicBool>,
    release: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    accept: Option<std::thread::JoinHandle<()>>,
}

impl DelayedPollGateway {
    fn start(services: Arc<Services>) -> Self {
        Self::start_with(services, false)
    }

    fn start_failing_auth(services: Arc<Services>) -> Self {
        Self::start_with(services, true)
    }

    fn start_with(services: Arc<Services>, fail_auth: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind delayed poll gateway");
        let addr = listener.local_addr().expect("delayed poll gateway address");
        let seen = Arc::new(AtomicBool::new(false));
        let responded = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let accept = {
            let seen = Arc::clone(&seen);
            let responded = Arc::clone(&responded);
            let release = Arc::clone(&release);
            let stop = Arc::clone(&stop);
            let services = Arc::clone(&services);
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let seen = Arc::clone(&seen);
                            let responded = Arc::clone(&responded);
                            let release = Arc::clone(&release);
                            let stop = Arc::clone(&stop);
                            let services = Arc::clone(&services);
                            std::thread::spawn(move || {
                                let mut buffer = Vec::new();
                                let mut chunk = [0u8; 1024];
                                while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                    match stream.read(&mut chunk) {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                                    }
                                }
                                let request = String::from_utf8_lossy(&buffer);
                                let line = request.lines().next().unwrap_or_default();
                                if line.starts_with("GET /admin/auth/status ") {
                                    seen.store(true, Ordering::SeqCst);
                                    while !release.load(Ordering::SeqCst)
                                        && !stop.load(Ordering::SeqCst)
                                    {
                                        std::thread::sleep(Duration::from_millis(1));
                                    }
                                    if fail_auth {
                                        respond_json(
                                            &mut stream,
                                            "500 Internal Server Error",
                                            r#"{"error":"synthetic auth failure"}"#,
                                        );
                                    } else {
                                        respond_json(&mut stream, "200 OK", r#"{"state":"valid"}"#);
                                    }
                                    responded.store(true, Ordering::SeqCst);
                                } else if line.starts_with("GET /health ") {
                                    respond_poll_health(&mut stream, &request);
                                } else {
                                    respond_json(&mut stream, "404 Not Found", "{}");
                                }
                                let _ = services;
                            });
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            addr,
            seen,
            responded,
            release,
            stop,
            accept: Some(accept),
        }
    }

    fn port(&self) -> u16 {
        self.addr.port()
    }

    fn seen(&self) -> bool {
        self.seen.load(Ordering::SeqCst)
    }

    fn responded(&self) -> bool {
        self.responded.load(Ordering::SeqCst)
    }

    fn release(&self) {
        self.release.store(true, Ordering::SeqCst);
    }
}

impl Drop for DelayedPollGateway {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.release.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

fn respond_poll_health(stream: &mut TcpStream, request: &str) {
    use um_gateway::desktop_identity::{answer, CHALLENGE_HEADER, PROOF_HEADER};

    let body = r#"{"status":"ok","authentication":{"state":"valid"},"upstream_reachability":{"state":"ok","upstream_status":200},"activity":{"in_flight":0}}"#;
    let proof = request.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if key.eq_ignore_ascii_case(CHALLENGE_HEADER) {
            answer(&"a".repeat(64), value.trim())
        } else {
            None
        }
    });
    if let Some(value) = proof {
        assert!(!request.to_ascii_lowercase().contains("x-admin-control"));
        write!(
            stream,
            "HTTP/1.1 200 OK\r\n{PROOF_HEADER}: {value}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    } else {
        respond_json(stream, "200 OK", body);
    }
}

fn respond_json(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn open_window(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    window_size: Size<Pixels>,
) -> (VisualTestContext, Entity<ConsoleApp>, AnyWindowHandle) {
    let mut content = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let app = cx.new(|cx| ConsoleApp::new(window, cx, services.clone()));
        content = Some(app.clone());
        Root::new(app, window, cx)
    };
    let window = cx.open_window(window_size, build);
    let handle = window.into();
    (
        VisualTestContext::from_window(handle, cx),
        content.expect("the window ran its builder"),
        handle,
    )
}

#[test]
fn pages_keep_the_two_group_six_page_order() {
    assert_eq!(
        Page::ALL.map(Page::label),
        ["总览", "请求诊断", "运行日志", "模型目录", "设置", "帮助"]
    );
    assert_eq!(
        Page::ALL.map(Page::group),
        [
            um_desktop::app::pages::NavGroup::Observe,
            um_desktop::app::pages::NavGroup::Observe,
            um_desktop::app::pages::NavGroup::Observe,
            um_desktop::app::pages::NavGroup::Observe,
            um_desktop::app::pages::NavGroup::Configure,
            um_desktop::app::pages::NavGroup::Configure,
        ]
    );
    assert_eq!(Page::ALL.map(Page::index), [0, 1, 2, 3, 4, 5]);
}

#[gpui_kit::test]
fn the_six_page_sidebar_navigates_every_page(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-nav");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|window, cx| window.render_frame(cx));

    for page in Page::ALL {
        window.update(|window, cx| {
            window.click(format!("nav-{}", page.key()), cx);
            let root = window.find(format!("page-{}", page.key()));
            assert!(root.visible(), "{}", page.label());
            assert_eq!(root.label(), Some(page.label()));
            assert!(root.bounds().size.width > px(0.));
            assert!(root.bounds().size.height > px(0.));
            assert_eq!(app.read(cx).page(), page);
        });
    }
}

#[gpui_kit::test]
fn inline_icon_motion_keeps_navigation_on_the_whole_row(cx: &mut TestAppContext) {
    use gpui_kit::{point, MouseButton};
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-inline-nav");
    let (mut window, app, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(1060.), px(720.)),
    );
    let bounds = |window: &mut VisualTestContext| {
        window.update(|w, cx| {
            w.render_frame(cx);
            w.find("nav-requests").bounds()
        })
    };
    let row = bounds(&mut window);
    let at = point(row.right() - px(9.), row.center().y);
    window.simulate_mouse_move(at, None, Default::default());
    assert_eq!(row, bounds(&mut window));
    window.simulate_mouse_down(at, MouseButton::Left, Default::default());
    assert_eq!(row, bounds(&mut window));
    window.update(|_, cx| assert_eq!(app.read(cx).page(), Page::Overview));
    window.simulate_mouse_up(at, MouseButton::Left, Default::default());
    assert_eq!(row, bounds(&mut window));
    window.update(|_, cx| assert_eq!(app.read(cx).page(), Page::Requests));
}

#[gpui_kit::test]
fn collapsing_the_sidebar_keeps_icons_and_navigation(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("gpui-sidebar");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|window, cx| {
        window.render_frame(cx);
        let expanded = window.find("console-sidebar");
        assert!(
            expanded.bounds().size.width >= px(179.) && expanded.bounds().size.width <= px(181.),
            "展开侧栏保持 180px，实际 {:?}",
            expanded.bounds().size.width
        );
        window.click("sidebar-toggle", cx);
        assert!(app.read(cx).sidebar_collapsed());
        let collapsed = window.find("console-sidebar");
        assert!(
            collapsed.bounds().size.width >= px(55.) && collapsed.bounds().size.width <= px(57.),
            "仅图标侧栏保持 56px，实际 {:?}",
            collapsed.bounds().size.width
        );
        let account = window.find("sidebar-account");
        assert!(account.visible());
        assert_eq!(account.label(), Some("登录 UM 账号"));
        assert!(account.bounds().top() >= window.find("nav-help").bounds().bottom());
        window.click("sidebar-account", cx);
        assert!(window.find("login-dialog").visible());
        window.click("login-close", cx);
        window.click("nav-logs", cx);
        assert_eq!(app.read(cx).page(), Page::Logs);
        assert!(window.find("page-logs").visible());
    });
}

#[gpui_kit::test]
fn the_narrow_window_uses_the_icon_rail_and_keeps_the_page_reachable(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-narrow");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, app, handle) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|window, cx| window.render_frame(cx));

    window
        .cx
        .simulate_window_resize(handle, size(px(540.), px(420.)));
    window.cx.simulate_window_scale_factor_change(handle, 1.5);
    let window_bounds = window
        .update_window(handle, |_, window, _| window.bounds())
        .unwrap();
    window.update(|window, cx| {
        window.render_frame(cx);
        let sidebar = window.find("console-sidebar");
        assert!(
            sidebar.bounds().size.width >= px(55.) && sidebar.bounds().size.width <= px(57.),
            "540×420 窄窗自动收起为 56px，实际 {:?}",
            sidebar.bounds().size.width
        );
        assert!(!app.read(cx).sidebar_collapsed(), "偏好仍为展开");
        let page = window.find("page-overview");
        assert!(page.visible());
        assert!(page.bounds().size.width > px(0.));
        assert!(page.bounds().size.height > px(0.));
        assert!(
            page.bounds().size.width <= window_bounds.size.width,
            "页面根元素不能超出窗口宽度：{:?} > {:?}",
            page.bounds().size.width,
            window_bounds.size.width
        );
        assert!(
            page.bounds().size.height <= window_bounds.size.height,
            "页面根元素不能超出窗口高度：{:?} > {:?}",
            page.bounds().size.height,
            window_bounds.size.height
        );
        assert!(window.find("page-overview-scroll").visible());
        window.click("nav-models", cx);
        assert_eq!(app.read(cx).page(), Page::Models);
        assert!(window.find("page-models").visible());
    });
}

#[test]
fn reduced_transparency_uses_opaque_and_default_uses_mica() {
    assert_eq!(window_background(true), WindowBackgroundAppearance::Opaque);
    assert_eq!(
        window_background(false),
        WindowBackgroundAppearance::MicaBackdrop
    );

    assert!(
        shell_background(&DesktopConfig::default()).a < 1.0,
        "默认壳表面必须半透明，让 Mica 透出"
    );
    let reduced = DesktopConfig {
        settings: Settings {
            reduce_transparency: true,
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    assert_eq!(
        shell_background(&reduced).a,
        1.0,
        "降低透明度必须回到不透明主题背景"
    );
}

#[gpui_kit::test]
fn navigation_keeps_neutral_surfaces_and_an_accent_indicator(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-nav-colors");
    let (mut window, _, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(1060.), px(720.)),
    );
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        window.update(|w, cx| theme::apply_theme_mode(mode, Some(w), cx));
        window.simulate_mouse_move(gpui_kit::point(px(450.), px(14.)), None, Default::default());
        let row = window.update(|w, cx| {
            w.render_frame(cx);
            w.find("nav-overview").bounds()
        });
        let surface = |v: &mut VisualTestContext| {
            v.update(|w, cx| {
                w.render_frame(cx);
                let bounds = row.scale(w.scale_factor());
                let quads = w.painted_quads();
                let color = quads
                    .iter()
                    .find(|quad| quad.bounds == bounds)
                    .and_then(|quad| quad.background.as_solid())
                    .expect("selected row has a surface");
                assert!(color.s < 0.01 && color.a > 0., "{mode:?} / {color:?}");
                assert!(quads.iter().any(|quad| {
                    bounds.contains(&quad.bounds.center())
                        && quad.bounds.size.width == px(3.).scale(w.scale_factor())
                        && quad.background.as_solid() == Some(Theme::global(cx).primary)
                }));
                color
            })
        };
        let idle = surface(&mut window);
        assert!(idle.l < 1. || idle.a < 1.);
        window.simulate_mouse_move(row.center(), None, Default::default());
        let hover = surface(&mut window);
        assert_ne!(idle, hover);
        window.simulate_mouse_down(
            row.center(),
            gpui_kit::MouseButton::Left,
            Default::default(),
        );
        assert_ne!(surface(&mut window), hover);
        window.simulate_mouse_up(
            row.center(),
            gpui_kit::MouseButton::Left,
            Default::default(),
        );
        assert_eq!(surface(&mut window), hover);

        let other = window.update(|w, _| w.find("nav-requests").bounds());
        window.simulate_mouse_move(other.center(), None, Default::default());
        let other_fill = |v: &mut VisualTestContext| {
            v.update(|w, cx| {
                w.render_frame(cx);
                let bounds = other.scale(w.scale_factor());
                let fill = w
                    .painted_quads()
                    .iter()
                    .find(|quad| quad.bounds == bounds)
                    .and_then(|quad| quad.background.as_solid())
                    .expect("the pointer gives feedback on an inactive row");
                assert!(fill.s < 0.01 && fill.a > 0.);
                fill
            })
        };
        let other_hover = other_fill(&mut window);
        window.simulate_mouse_down(
            other.center(),
            gpui_kit::MouseButton::Left,
            Default::default(),
        );
        assert_ne!(other_fill(&mut window), other_hover);
        window.simulate_mouse_up(
            row.center(),
            gpui_kit::MouseButton::Left,
            Default::default(),
        );
    }
}

#[gpui_kit::test]
fn theme_modes_switch_between_dark_light_and_system(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-theme");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, _app, _) = open_window(cx, services, size(px(1060.), px(720.)));

    cx.update(|cx| theme::apply_theme_mode(ThemeMode::Dark, None, cx));
    assert!(cx.update(|cx| Theme::global(cx).is_dark()));
    assert!(!cx.update(|cx| Theme::global(cx).focus_ring));
    window.update(|window, cx| window.render_frame(cx));

    cx.update(|cx| theme::apply_theme_mode(ThemeMode::Light, None, cx));
    assert!(!cx.update(|cx| Theme::global(cx).is_dark()));
    assert!(!cx.update(|cx| Theme::global(cx).focus_ring));
    window.update(|window, cx| window.render_frame(cx));

    cx.update(|cx| theme::apply_theme_mode(ThemeMode::System, None, cx));
    let system_dark = matches!(
        cx.update(|cx| cx.window_appearance()),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    assert_eq!(cx.update(|cx| Theme::global(cx).is_dark()), system_dark);
}

#[gpui_kit::test]
fn closing_hides_to_the_tray_and_tray_events_map_to_actions(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-shell");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.update(cx, |app, _| app.shell_action(ShellEvent::CloseRequested)),
            ShellAction::HideWindow
        );
        assert!(!app.read(cx).shell_state().visible());
        assert_eq!(
            app.update(cx, |app, _| app.shell_action(ShellEvent::TrayShow)),
            ShellAction::ShowWindow
        );
        assert!(app.read(cx).shell_state().visible());
        assert!(!app.read(cx).services().paused());
        let close = app.update(cx, |app, _| app.shell_action(ShellEvent::CloseRequested));
        app.update(cx, |app, _| app.apply_shell_pause(close));
        assert!(
            app.read(cx).services().paused(),
            "隐藏到托盘必须暂停页面刷新"
        );
        let show = app.update(cx, |app, _| app.shell_action(ShellEvent::TrayShow));
        app.update(cx, |app, _| app.apply_shell_pause(show));
        assert!(
            !app.read(cx).services().paused(),
            "托盘恢复必须重新允许页面刷新"
        );
        assert_eq!(
            app.update(cx, |app, _| app.shell_action(ShellEvent::TrayQuit)),
            ShellAction::Quit
        );
        assert!(app.read(cx).shell_state().quitting());
    });
}

#[gpui_kit::test]
fn account_dialog_first_open_skip_and_both_entries(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-first-open");
    let services = services(&dir, LoadOutcome::Missing);
    let mut config = services.config_snapshot();
    config.intro_dismissed = false;
    services.store_config(&config);
    let (mut window, app, _) = open_window(cx, services.clone(), size(px(1060.), px(720.)));
    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("login-dialog").visible());
        window.click("login-skip", cx);
        assert!(services.config_snapshot().intro_dismissed);
        assert!(window.try_find("login-dialog").is_none());
        let login = window.find("overview-login-dot");
        assert!(login.visible());
        assert_eq!(login.label(), Some("未知"));
        let configure = window.find("overview-configure-account");
        assert!(configure.visible());
        assert_eq!(configure.label(), Some("配置账号"));
        assert_eq!(app.read(cx).page(), Page::Overview);

        window.click("overview-configure-account-button", cx);
    });
    window.cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("login-dialog").visible());
        assert!(window.try_find("login-skip").is_none());
        window.click("login-close", cx);
        window.click("nav-settings", cx);
        assert!(window.try_find("settings-account-input").is_none());
        assert!(window.try_find("settings-password-input").is_none());
        window.click("sidebar-account", cx);
        assert!(window.find("login-dialog").visible());
        window.click("login-close", cx);
        assert_eq!(app.read(cx).page(), Page::Settings);
    });
}

#[gpui_kit::test]
fn account_dialog_keyboard_validation_and_privacy(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-login-keyboard");
    let (mut window, _, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(540.), px(420.)),
    );
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("sidebar-account", cx);
        #[cfg(windows)]
        {
            let storage = w.find("login-storage").label().unwrap().to_string();
            assert_eq!(
                storage,
                "验证成功后，账号和密码由 Windows 当前用户 DPAPI 保护"
            );
            assert!(!storage.contains("明文"));
        }
        #[cfg(not(windows))]
        {
            let storage = w.find("login-storage").label().unwrap().to_string();
            assert_eq!(storage, "验证成功后，账号和密码将保存在本机");
            assert!(!storage.contains("DPAPI"));
        }
        w.click("login-submit", cx);
        assert_eq!(
            w.find("login-account-error").label(),
            Some("请输入 UM 账号")
        );
        w.click("login-account", cx);
        w.input("student", cx);
        w.press("tab", cx);
        w.press("enter", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("login-password-error").label(),
            Some("请输入 UM 密码")
        );
        w.input("fixture-secret", cx);
        w.click("login-toggle", cx);
        assert_eq!(w.find("login-password").label(), Some("UM 密码，已显示"));
        w.click("login-toggle", cx);
        assert_eq!(w.find("login-password").label(), Some("UM 密码，已隐藏"));
        w.click("login-remember", cx);
        assert_eq!(
            w.find("login-storage").label(),
            Some("不保存密码，仍可复用有效登录态")
        );
        w.click("login-submit", cx);
        assert!(w.find("login-error").label().unwrap().contains("网关"));
        assert!(!um_desktop::account::credentials_path(dir.path()).exists());
    });
}

#[gpui_kit::test]
fn settings_about_shows_um2api_brand_and_package_version(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("settings-about");
    let (mut window, _, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(1060.), px(720.)),
    );
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click("nav-settings", cx);
        window.click("settings-nav-about", cx);
        window.render_frame(cx);
        assert!(window.find("settings-about-row").visible());
        assert_eq!(window.find("settings-about-brand").label(), Some("UM2API"));
        assert!(window.find("settings-version").visible());
        assert_eq!(
            window.find("settings-version").label(),
            Some(env!("CARGO_PKG_VERSION"))
        );
    });
}

#[gpui_kit::test]
fn shell_preferences_and_refresh_survive_reopening(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("shell-preferences");
    let size = size(px(1060.), px(720.));
    let (mut window, app, _) = open_window(cx, services(&dir, LoadOutcome::Missing), size);
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click("sidebar-toggle", cx);
        assert_eq!(
            window.find("console-status-bar").bounds().size.height,
            px(28.)
        );
        assert_eq!(window.find("status-port").label(), Some("7999"));
        window.click("status-gateway", cx);
        assert!(window.find("gateway-details").visible());
        window.click("gateway-details-close", cx);
        window.click("status-bar-refresh-toggle", cx);
        window.click("status-refresh-30", cx);
        assert_eq!(
            window.find("status-bar-refresh-toggle").label(),
            Some("每 30 秒刷新")
        );
        app.update(cx, |app, cx| app.refresh_overview_at(1_735_704_000_000, cx));
    });
    window.cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("status-last-refresh").label(),
            Some("最近刷新 12:00:00")
        );
        window.click("nav-settings", cx);
        window.click("settings-nav-about", cx);
        window.render_frame(cx);
        assert!(window.find("settings-version").visible());
    });
    let reopened = services(&dir, LoadOutcome::Missing);
    let um_desktop::config::LoadOutcome::Loaded(config) =
        um_desktop::config::load_from(&dir.path().join("desktop.json"))
    else {
        panic!("外观偏好未保存")
    };
    reopened.store_config(&config);
    let (mut window, _, _) = open_window(cx, reopened, size);
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("console-sidebar").bounds().size.width, px(56.));
        assert_eq!(
            window.find("status-bar-refresh-toggle").label(),
            Some("每 30 秒刷新")
        );
    });
}

#[gpui_kit::test]
fn keyboard_zoom_changes_logical_size_and_restores_default(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("app-zoom");
    let svc = services(&dir, LoadOutcome::Missing);
    let (mut w, _, _) = open_window(cx, svc.clone(), size(px(1060.), px(720.)));
    w.update(|window, cx| {
        window.render_frame(cx);
        let normal = window.rem_size();
        window.press("ctrl-=", cx);
        window.render_frame(cx);
        assert!(window.rem_size() > normal);
        window.press("ctrl-0", cx);
        window.render_frame(cx);
        assert_eq!(window.rem_size(), normal);
    });
}

#[gpui_kit::test]
fn recovery_banner_follows_the_round_and_preserves_navigation(cx: &mut TestAppContext) {
    use um_desktop::account::AuthStatus;
    cx.update(gpui_kit::init);
    let dir = TempDir::new("notice");
    let (mut w, app, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(1060.), px(720.)),
    );
    w.update(|window, cx| {
        window.render_frame(cx);
        window.click("nav-help", cx);
        let mut s = AuthStatus::parse(
            &serde_json::json!({"state":"logging_in","login":{"phase":"awaiting_duo"}}),
        )
        .unwrap();
        app.update(cx, |app, cx| {
            assert!(app.handle_auth_notification(&s, true, cx).is_none())
        });
        window.render_frame(cx);
        assert!(window.find("login-banner").label().unwrap().contains("Duo"));
        assert!(window.try_find("login-banner-continue").is_none());
        s.manual_reason = Some("duo_prompt_waiting".into());
        app.update(cx, |app, cx| {
            assert!(app.handle_auth_notification(&s, true, cx).is_some())
        });
        window.render_frame(cx);
        assert!(window
            .find("login-banner")
            .label()
            .unwrap()
            .contains("手机"));
        let ok = AuthStatus::parse(&serde_json::json!({"state":"valid"})).unwrap();
        app.update(cx, |app, cx| {
            app.handle_auth_notification(&ok, false, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("login-banner").is_none());
        assert_eq!(app.read(cx).page(), Page::Help);
    });
}

#[gpui_kit::test]
fn changing_account_opens_an_empty_isolated_form_and_cancel_keeps_a(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("switch-form");
    um_desktop::account::save_to(
        &um_desktop::account::credentials_path(dir.path()),
        &um_desktop::account::Credentials {
            account: "alpha".into(),
            password: "fixture".into(),
        },
    )
    .unwrap();
    let svc = services(
        &dir,
        LoadOutcome::Loaded(um_desktop::account::Credentials {
            account: "alpha".into(),
            password: "fixture".into(),
        }),
    );
    let (mut w, app, _) = open_window(cx, svc.clone(), size(px(1060.), px(720.)));
    let valid =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state":"valid"})).unwrap();
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&valid, false, cx);
    });
    w.update(|w, cx| {
        w.render_frame(cx);
        w.click("sidebar-account", cx);
        w.click("account-change", cx);
        assert_eq!(w.find("login-dialog").label(), Some("更换 UM 账号"));
        w.click("login-submit", cx);
        assert!(w.find("login-account-error").visible());
        w.click("login-close", cx);
        assert_eq!(w.find("sidebar-account").label(), Some("alpha，已登录"));
        w.click("sidebar-account", cx);
        w.click("account-change", cx);
        w.render_frame(cx);
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.try_find("login-dialog").is_none());
        assert_eq!(w.find("sidebar-account").label(), Some("alpha，已登录"));
    });
}

#[gpui_kit::test]
fn enlarged_narrow_overview_scrolls_past_the_toolbar_even_with_an_alert(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("large-overview-toolbar");
    let svc = services(&dir, LoadOutcome::Missing);
    let mut cfg = svc.config_snapshot();
    cfg.settings.auto_refresh = um_desktop::config::AutoRefresh::Off;
    cfg.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
    cfg.settings.compact = true;
    svc.store_config(&cfg);
    let (mut w, app, handle) = open_window(cx, svc, size(px(540.), px(420.)));
    w.cx.simulate_window_scale_factor_change(handle, 1.5);
    let auth = um_desktop::account::AuthStatus::parse(
        &serde_json::json!({"state":"failed","error":"upstream_credential_rejected"}),
    )
    .unwrap();
    app.update(cx, |app, cx| app.handle_auth_notification(&auth, false, cx));
    w.update(|window, cx| {
        window.render_frame(cx);
        let scroll = window.find("page-overview-scroll").bounds();
        let header = window.find("page-overview-header").bounds();
        assert!(
            scroll.size.height >= px(200.),
            "可滚动区域仅有 {:?}",
            scroll.size.height
        );
        assert!(header.top() >= scroll.top());
        assert!(header.right() <= scroll.right());
        assert!(window.find("overview-refresh").bounds().right() <= scroll.right());
        let refresh = window.find("status-bar-refresh-toggle");
        assert_eq!(refresh.label(), Some("自动刷新已关闭"));
        let stamp = window.find("status-last-refresh").bounds();
        assert!(stamp.left() >= window.find("status-port").bounds().right());
        assert!(refresh.bounds().right() <= window.find("console-status-bar").bounds().right());
        assert_eq!(
            window.find("status-refresh-caption").label(),
            Some("自动刷新已关闭")
        );
    });
}

#[gpui_kit::test]
fn authentication_does_not_move_settings_at_large_zoom(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("stable-navigation");
    let svc = services(&dir, LoadOutcome::Missing);
    let mut config = svc.config_snapshot();
    config.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
    svc.store_config(&config);
    let (mut w, app, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    let prior = w.update(|w, cx| {
        w.render_frame(cx);
        w.find("nav-settings").bounds()
    });
    let auth =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state":"valid"})).unwrap();
    app.update(cx, |app, cx| app.handle_auth_notification(&auth, false, cx));
    w.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("sidebar-account-status").visible());
        assert_eq!(w.find("nav-settings").bounds(), prior);
    });
}

#[gpui_kit::test]
fn account_menu_dismisses_without_activating_the_control_below(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("account-dismiss");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    let valid =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state":"valid"})).unwrap();
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&valid, false, cx)
    });
    let click = |window: &mut gpui_kit::VisualTestContext, id: &'static str| {
        let at = window.update(|w, cx| {
            w.render_frame(cx);
            w.find(id).bounds().center()
        });
        window.simulate_click(at, Default::default());
        window.update(|w, cx| w.render_frame(cx));
    };
    let open = |window: &mut gpui_kit::VisualTestContext| {
        window.update(|w, _| w.try_find("account-menu").is_some())
    };
    click(&mut window, "sidebar-account");
    assert!(open(&mut window));
    click(&mut window, "account-menu-name");
    assert!(open(&mut window), "菜单内点击不应被外层拦截");
    click(&mut window, "nav-requests");
    assert!(!open(&mut window), "点击账号菜单外必须收起");
    window.update(|_, cx| assert_eq!(app.read(cx).page(), Page::Overview));
    click(&mut window, "nav-requests");
    window.update(|_, cx| assert_eq!(app.read(cx).page(), Page::Requests));
    click(&mut window, "sidebar-account");
    assert!(open(&mut window));
    click(&mut window, "sidebar-account");
    assert!(!open(&mut window));
    click(&mut window, "sidebar-account");
    assert!(open(&mut window));
    window.update(|w, cx| {
        w.press("escape", cx);
        w.render_frame(cx);
    });
    assert!(!open(&mut window));
    window.update(|_, cx| assert_eq!(app.read(cx).page(), Page::Requests));
}

#[gpui_kit::test]
fn enlarged_account_entry_keeps_its_name_and_status_in_the_sidebar(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("large-account-entry");
    let account = "fixture-account-with-a-very-long-name@example.invalid";
    let saved = um_desktop::account::Credentials {
        account: account.into(),
        password: "fixture".into(),
    };
    um_desktop::account::save_to(&um_desktop::account::credentials_path(dir.path()), &saved)
        .unwrap();
    let svc = services(&dir, LoadOutcome::Loaded(saved));
    let mut cfg = svc.config_snapshot();
    cfg.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
    svc.store_config(&cfg);
    let (mut w, app, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    let valid =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state":"valid"})).unwrap();
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&valid, false, cx);
    });
    w.update(|window, cx| {
        window.render_frame(cx);
        let area = window.find("console-sidebar").bounds();
        let name = window.find("sidebar-account-name");
        assert_eq!(name.label(), Some(account));
        assert!(name.bounds().right() <= area.right());
        let status = window.find("sidebar-account-status");
        assert_eq!(status.label(), Some("已登录"));
        assert!(status.bounds().bottom() <= area.bottom());
        assert!(status.bounds().top() >= name.bounds().bottom());
        window.click("sidebar-account", cx);
        window.render_frame(cx);
        assert_eq!(window.find("account-menu-name").label(), Some(account));
        assert!(
            window.find("account-menu-name").bounds().right()
                <= window.find("account-menu").bounds().right()
        );
    });
}

#[gpui_kit::test]
fn starting_account_never_opens_a_second_login_before_confirmation(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("account-starting");
    let svc = services(&dir, LoadOutcome::Missing);
    svc.gateway.lock().unwrap().state = GatewayState::Starting;
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("sidebar-account").label(), Some("UM 账号，确认中"));
        w.click("sidebar-account", cx);
        w.render_frame(cx);
        assert!(w.try_find("login-account").is_none());
        assert!(w.try_find("account-menu").is_none());
    });
}

#[gpui_kit::test]
fn capture_startup_failure_never_claims_recording_is_off(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("startup-capture");
    let svc = services(&dir, LoadOutcome::Missing);
    svc.gateway.lock().unwrap().state = GatewayState::Running {
        ownership: um_desktop::gateway::Ownership::Attached,
    };
    svc.capture_startup.mark_unknown("回环不可用".into());
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("capture-banner").label().unwrap().contains("未确认"));
        w.click("nav-help", cx);
        w.render_frame(cx);
        assert!(w.find("capture-banner-stop").visible());
    });
}

#[gpui_kit::test]
fn capture_banner_stops_the_same_session_from_another_page(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("shell-capture");
    let svc = services(&dir, LoadOutcome::Missing);
    svc.paths.ensure_dirs().unwrap();
    um_desktop::gateway::ensure_control_token(&svc.paths.control_token).unwrap();
    let upstream = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = um_gateway::GatewayServer::start(um_gateway::GatewayConfig {
        candidate: true,
        desktop_instance: true,
        role: um_gateway::Role::Local,
        upstream_base_url: format!("http://{}", upstream.local_addr().unwrap()),
        control_token_file: Some(svc.paths.control_token.clone()),
        capture_dir: Some(svc.paths.instance_dir.join("capture")),
        ..Default::default()
    })
    .unwrap();
    // 关闭测试监听以便无关的目录读取立即返回，避免等待空服务器。
    drop(upstream);
    svc.set_port(gateway.addr().port());
    svc.gateway.lock().unwrap().state = GatewayState::Running {
        ownership: um_desktop::gateway::Ownership::Managed,
    };
    let client =
        um_desktop::capture::CaptureClient::new(svc.base_url(), svc.control_token().unwrap());
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(880.)));
    for id in [
        "nav-settings",
        "settings-nav-data",
        "capture-toggle",
        "nav-help",
    ] {
        window.cx.run_until_parked();
        window.update(|w, cx| {
            w.render_frame(cx);
            w.click(id, cx);
        });
    }
    window.cx.run_until_parked();
    assert!(client.state().unwrap().active);
    assert!(client.status().unwrap().active);
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w
            .find("capture-banner")
            .label()
            .unwrap()
            .contains("15 分钟"));
        w.click("capture-banner-stop", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("capture-banner").is_none());
    });
    assert!(!client.state().unwrap().active);
    assert!(!client.status().unwrap().active);
}

#[gpui_kit::test]
fn losing_the_tray_never_leaves_a_hidden_console(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("no-tray");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, app, _) = open_window(cx, services.clone(), size(px(540.), px(420.)));
    assert!(!window.simulate_close());
    window.update(|window, cx| {
        let root = app.read(cx);
        assert!(
            root.shell_state().visible(),
            "托盘不可用时，关闭按钮不能隐藏窗口"
        );
        assert!(!root.shell_state().quitting());
        assert!(!services.paused());
        assert!(!services.config_snapshot().tray_hint_seen);
        window.render_frame(cx);
        assert!(window
            .find("tray-unavailable")
            .label()
            .unwrap()
            .contains("托盘"));
        #[cfg(windows)]
        assert_eq!(window.find("close").label(), Some("关闭到系统托盘"));
    });
}

#[cfg(windows)]
#[gpui_kit::test]
fn a_client_area_close_click_applies_the_same_tray_and_password_guards(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("client-close");
    let svc = services(&dir, LoadOutcome::Missing);
    let (mut win, app, _) = open_window(cx, svc.clone(), size(px(540.), px(420.)));
    win.update(|w, cx| {
        w.activate_window();
        w.render_frame(cx);
        w.click("sidebar-account", cx);
        w.click("login-toggle", cx);
        assert_eq!(w.find("login-password").label(), Some("UM 密码，已显示"));
        assert!(w.try_find("tray-unavailable").is_none());
        w.click("close", cx);
        w.render_frame(cx);
        assert_eq!(w.find("login-password").label(), Some("UM 密码，已隐藏"));
        assert!(w.find("tray-unavailable").visible());
        assert!(app.read(cx).shell_state().visible());
        assert!(!svc.paused() && !svc.config_snapshot().tray_hint_seen);
    });
}

#[gpui_kit::test]
fn login_never_covers_window_buttons_or_the_tray_failure_notice(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("login-tray");
    let (mut w, _, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(540.), px(420.)),
    );
    w.update(|win, cx| {
        win.activate_window();
        win.render_frame(cx);
        win.click("sidebar-account", cx);
        win.render_frame(cx);
        win.click("login-toggle", cx);
        assert_eq!(win.find("login-password").label(), Some("UM 密码，已显示"));
    });
    assert!(!w.simulate_close());
    w.update(|win, cx| {
        win.render_frame(cx);
        let controls = win.find("shell-title-bar").bounds();
        let overlay = win.find("login-layer").bounds();
        let notice = win.find("tray-fallback-quit").bounds();
        assert!(
            overlay.top() >= controls.bottom() && overlay.top() >= notice.bottom(),
            "{overlay:?} {controls:?} {notice:?}"
        );
        assert_eq!(win.find("login-password").label(), Some("UM 密码，已隐藏"));
        assert!(win.find("login-submit").visible());
    });
}

#[gpui_kit::test]
fn password_eye_is_inline_and_hides_on_blur_submit_and_resume(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("password-eye");
    let (mut window, _, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(540.), px(420.)),
    );
    window.update(|w, cx| {
        w.activate_window();
        w.render_frame(cx);
        w.click("sidebar-account", cx);
        w.click("login-account", cx);
        w.input("sample", cx);
        w.click("login-password", cx);
        w.input("demo-input", cx);
        w.press("tab", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.last_input_was_keyboard());
        assert!(
            w.try_find("login-toggle-hint").is_some(),
            "Tab 应聚焦密码框右侧的眼睛"
        );
        assert_eq!(w.find("login-toggle-hint").label(), Some("显示密码"));
        w.press("space", cx);
        w.render_frame(cx);
        assert_eq!(w.find("login-toggle-hint").label(), Some("隐藏密码"));
        w.press("space", cx);
        let field = w.find("login-password").bounds();
        let eye = w.find("login-toggle").bounds();
        assert!(
            field.contains(&eye.center()),
            "密码切换按钮应位于输入框内部"
        );
        w.click("login-toggle", cx);
        assert_eq!(w.find("login-password").label(), Some("UM 密码，已显示"));
    });
    window.deactivate_window();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("login-password").label(), Some("UM 密码，已隐藏"));
        w.activate_window();
        w.click("login-toggle", cx);
        w.click("login-close", cx);
        w.click("sidebar-account", cx);
        assert_eq!(w.find("login-password").label(), Some("UM 密码，已隐藏"));
        w.click("login-toggle", cx);
        w.click("login-submit", cx);
        assert_eq!(w.find("login-password").label(), Some("UM 密码，已隐藏"));
        assert!(
            w.find("login-error").label().unwrap().contains("网关"),
            "关闭后继续同一次登录，已填字段应通过非空校验"
        );
        w.click("login-password", cx);
        w.press("escape", cx);
        assert!(w.try_find("login-dialog").is_none());
        w.click("sidebar-account", cx);
        w.click("login-submit", cx);
        assert!(
            w.try_find("login-account-error").is_some(),
            "取消后不应复用输入"
        );
    });
}

#[gpui_kit::test]
fn sidebar_rapid_double_click_keeps_the_last_rendered_ratio(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-double");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(180.));
        let toggle = view.find("sidebar-toggle").bounds().center();
        dispatch_click(view, toggle, cx);
        dispatch_click(view, toggle, cx);
    });
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(
            view.find("console-sidebar").bounds().size.width,
            px(180.),
            "同一帧内快速双击应回到最近渲染比例，不能从固定端点重启"
        );
        assert!(!app.read(cx).sidebar_collapsed());
    });
}

fn dispatch_click(
    view: &mut Window,
    position: gpui_kit::Point<gpui_kit::Pixels>,
    cx: &mut gpui_kit::App,
) {
    use gpui_kit::InputEvent as _;
    view.dispatch_event(
        gpui_kit::MouseDownEvent {
            position,
            modifiers: gpui_kit::Modifiers::default(),
            button: gpui_kit::MouseButton::Left,
            click_count: 1,
            first_mouse: false,
        }
        .to_platform_input(),
        cx,
    );
    view.dispatch_event(
        gpui_kit::MouseUpEvent {
            position,
            modifiers: gpui_kit::Modifiers::default(),
            button: gpui_kit::MouseButton::Left,
            click_count: 1,
        }
        .to_platform_input(),
        cx,
    );
}

#[gpui_kit::test]
fn sidebar_mid_animation_reversal_does_not_jump_back(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-reverse");
    let services = services_with_sidebar(&dir, um_desktop::config::SidebarMode::IconsOnly);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(56.));
        let toggle = view.find("sidebar-toggle").bounds().center();
        dispatch_click(view, toggle, cx);
        view.render_frame(cx);
        let mid = view.find("console-sidebar").bounds().size.width;
        assert!(
            mid >= px(56.) && mid <= px(180.),
            "展开首帧应位于两端之间，实际 {:?}",
            mid
        );
        dispatch_click(view, toggle, cx);
        view.render_frame(cx);
        let reversed = view.find("console-sidebar").bounds().size.width;
        assert!(
            reversed <= mid + px(1.),
            "动画中途反向不应跳回固定端点：{mid:?} -> {reversed:?}"
        );
    });
    assert!(cx.read(|cx| app.read(cx).sidebar_collapsed()));
}

#[gpui_kit::test]
fn sidebar_reduced_motion_reflects_effective_state_immediately(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("gpui-rail-reduced");
    let services = services_with_sidebar(&dir, um_desktop::config::SidebarMode::IconsOnly);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("console-sidebar").bounds().size.width, px(56.));
        window.click("sidebar-toggle", cx);
        window.render_frame(cx);
        assert_eq!(window.find("console-sidebar").bounds().size.width, px(180.));
        assert!(!app.read(cx).sidebar_collapsed());
        window.click("sidebar-toggle", cx);
        window.render_frame(cx);
        assert_eq!(window.find("console-sidebar").bounds().size.width, px(56.));
        assert!(app.read(cx).sidebar_collapsed());
    });
}

#[gpui_kit::test]
fn sidebar_drag_cancels_the_transition_and_keeps_width(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-drag");
    let services = services_with_sidebar(&dir, um_desktop::config::SidebarMode::IconsOnly);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|view, cx| {
        use gpui_kit::InputEvent as _;
        view.render_frame(cx);
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(56.));
        let toggle = view.find("sidebar-toggle").bounds().center();
        dispatch_click(view, toggle, cx);
        view.render_frame(cx);
        let resize = view.find("sidebar-resize").bounds().center();
        let target_x = px(240.);
        view.dispatch_event(
            gpui_kit::MouseDownEvent {
                position: resize,
                modifiers: gpui_kit::Modifiers::default(),
                button: gpui_kit::MouseButton::Left,
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        for step in 1..=8 {
            let fraction = step as f32 / 8.;
            let position = gpui_kit::point(resize.x + (target_x - resize.x) * fraction, resize.y);
            view.dispatch_event(
                gpui_kit::MouseMoveEvent {
                    position,
                    pressed_button: Some(gpui_kit::MouseButton::Left),
                    modifiers: gpui_kit::Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
        }
        view.dispatch_event(
            gpui_kit::MouseUpEvent {
                position: gpui_kit::point(target_x, resize.y),
                modifiers: gpui_kit::Modifiers::default(),
                button: gpui_kit::MouseButton::Left,
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        view.render_frame(cx);
        let dragged = view.find("console-sidebar").bounds().size.width;
        assert!(
            dragged >= px(239.) && dragged <= px(241.),
            "拖动应取消过渡并立即显示新宽度，实际 {:?}",
            dragged
        );
        view.render_frame(cx);
        assert!(
            view.find("console-sidebar").bounds().size.width >= px(239.),
            "松手后不能续播旧动画"
        );
        assert!(!app.read(cx).sidebar_collapsed());
    });
}

#[gpui_kit::test]
fn sidebar_config_reduced_motion_reflects_effective_state_immediately(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-config-reduced");
    let services = services_with_settings(
        &dir,
        Settings {
            sidebar: um_desktop::config::SidebarMode::IconsOnly,
            reduced_motion: um_desktop::config::MotionPreference::Reduced,
            ..Settings::default()
        },
    );
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(56.));
        view.click("sidebar-toggle", cx);
    });
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(180.));
        assert!(!app.read(cx).sidebar_collapsed());
        view.click("sidebar-toggle", cx);
    });
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(56.));
        assert!(app.read(cx).sidebar_collapsed());
    });
}

#[gpui_kit::test]
fn forced_collapse_and_restore_do_not_replay_the_old_transition(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-forced");
    let services = services_with_sidebar(&dir, um_desktop::config::SidebarMode::IconsOnly);
    let (mut window, app, handle) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(56.));
    });
    let toggle = window.update(|view, _| view.find("sidebar-toggle").bounds().center());
    window.simulate_click(toggle, gpui_kit::Modifiers::default());
    window.update(|view, cx| {
        view.render_frame(cx);
        assert!(view.find("console-sidebar").bounds().size.width <= px(180.));
        assert!(!app.read(cx).sidebar_collapsed());
    });
    window
        .cx
        .simulate_window_resize(handle, size(px(540.), px(420.)));
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(
            view.find("console-sidebar").bounds().size.width,
            px(56.),
            "窄窗强制折叠应立即生效"
        );
        assert!(!app.read(cx).sidebar_collapsed(), "窄窗不覆盖保存偏好");
        assert!(view.try_find("sidebar-toggle").is_none());
    });
    window
        .cx
        .simulate_window_resize(handle, size(px(1060.), px(720.)));
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(
            view.find("console-sidebar").bounds().size.width,
            px(180.),
            "放大窗口应立即恢复有效状态，不续播旧动画"
        );
        view.render_frame(cx);
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(180.));
        assert!(!app.read(cx).sidebar_collapsed());
        assert!(view.find("sidebar-toggle").visible());
    });
}

#[gpui_kit::test]
fn explicit_sidebar_mode_change_cancels_the_transition(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-mode");
    let services = services_with_sidebar(&dir, um_desktop::config::SidebarMode::IconsOnly);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(56.));
        view.click("nav-settings", cx);
        view.click("settings-nav-appearance", cx);
        view.render_frame(cx);
    });
    let toggle = window.update(|view, _| view.find("sidebar-toggle").bounds().center());
    window.simulate_click(toggle, gpui_kit::Modifiers::default());
    window.update(|view, cx| {
        assert!(!app.read(cx).sidebar_collapsed());
        assert_eq!(
            app.read(cx).services().config_snapshot().settings.sidebar,
            um_desktop::config::SidebarMode::Expanded
        );
        let um_desktop::config::LoadOutcome::Loaded(saved) =
            um_desktop::config::load_from(&dir.path().join("desktop.json"))
        else {
            panic!("切换侧栏后应能从磁盘重新读取设置");
        };
        assert_eq!(
            saved.settings.sidebar,
            um_desktop::config::SidebarMode::Expanded
        );
        view.click("settings-sidebar-icons-button", cx);
    });
    window.update(|view, cx| {
        view.render_frame(cx);
        assert_eq!(
            view.find("console-sidebar").bounds().size.width,
            px(56.),
            "显式改模式应取消过渡并立即反映有效状态"
        );
        assert!(app.read(cx).sidebar_collapsed());
        assert_eq!(
            app.read(cx).services().config_snapshot().settings.sidebar,
            um_desktop::config::SidebarMode::IconsOnly
        );
        let um_desktop::config::LoadOutcome::Loaded(saved) =
            um_desktop::config::load_from(&dir.path().join("desktop.json"))
        else {
            panic!("切换侧栏后应能从磁盘重新读取设置");
        };
        assert_eq!(
            saved.settings.sidebar,
            um_desktop::config::SidebarMode::IconsOnly
        );
        view.render_frame(cx);
        assert_eq!(
            view.find("console-sidebar").bounds().size.width,
            px(56.),
            "取消后的下一帧不能续播旧过渡"
        );
    });
}

#[gpui_kit::test]
fn appearance_layout_survives_both_rail_widths_at_the_breakpoints(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("appearance-breakpoints");
    let svc = services_with_sidebar(&dir, um_desktop::config::SidebarMode::IconsOnly);
    let (mut window, _, handle) = open_window(cx, svc, size(px(1060.), px(880.)));
    window.update(|view, cx| {
        view.render_frame(cx);
        view.click("nav-settings", cx);
        view.click("settings-nav-appearance", cx);
    });
    for width in [
        800., 810., 850., 900., 960., 1024., 1079., 1080., 1120., 1280.,
    ] {
        window
            .cx
            .simulate_window_resize(handle, size(px(width), px(880.)));
        window.update(|view, cx| {
            view.render_frame(cx);
            let button = "settings-sidebar-icons-button";
            let before = view.find(button).bounds();
            let theme = view.find("settings-theme").bounds();
            let accent = view.find("settings-accent").bounds();
            view.click("sidebar-toggle", cx);
            view.render_frame(cx);
            let after = view.find(button).bounds();
            let end_theme = view.find("settings-theme").bounds();
            let end_accent = view.find("settings-accent").bounds();
            assert!(end_theme.size.width < theme.size.width, "{width} {theme:?} {end_theme:?}");
            assert!(after.contains(&before.center()), "{width}: {before:?} -> {after:?}, {theme:?} -> {end_theme:?}, {accent:?} -> {end_accent:?}");
            view.click("sidebar-toggle", cx);
            view.render_frame(cx);
            assert_eq!(view.find(button).bounds().center(), before.center(), "{width}");
        });
    }
}

#[gpui_kit::test]
fn small_zoom_keeps_fixed_theme_previews_stable_on_a_wide_rail(cx: &mut TestAppContext) {
    use gpui_kit::{point, MouseButton};
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("small-zoom-rail");
    let svc = services_with_settings(
        &dir,
        Settings {
            sidebar: um_desktop::config::SidebarMode::Expanded,
            zoom: um_desktop::config::Zoom::new(90).unwrap(),
            ..Default::default()
        },
    );
    let (mut window, _, handle) = open_window(cx, svc, size(px(1120.), px(880.)));
    let grip = window.update(|view, cx| {
        view.render_frame(cx);
        view.click("nav-settings", cx);
        view.click("settings-nav-appearance", cx);
        view.render_frame(cx);
        view.find("sidebar-resize").bounds().center()
    });
    let end = point(grip.x + px(76.), grip.y);
    window.simulate_mouse_move(grip, None, Default::default());
    window.simulate_mouse_down(grip, MouseButton::Left, Default::default());
    window.simulate_mouse_move(end, Some(MouseButton::Left), Default::default());
    window.simulate_mouse_up(end, MouseButton::Left, Default::default());
    for width in [972., 980., 1024., 1079., 1080., 1120.] {
        window
            .cx
            .simulate_window_resize(handle, size(px(width), px(880.)));
        window.update(|view, cx| {
            view.render_frame(cx);
            assert!(view.find("console-sidebar").bounds().size.width > px(220.));
            let button = "settings-sidebar-icons-button";
            let expanded = view.find(button).bounds();
            let theme = view.find("settings-theme").bounds();
            view.click("sidebar-toggle", cx);
            view.render_frame(cx);
            let collapsed = view.find(button).bounds();
            assert_eq!(
                view.find("settings-theme").bounds().size.height,
                theme.size.height,
                "width={width}"
            );
            assert!(
                collapsed.contains(&expanded.center()),
                "{width}: {expanded:?} -> {collapsed:?}"
            );
            view.click("sidebar-toggle", cx);
            view.render_frame(cx);
            assert_eq!(view.find(button).bounds().center(), expanded.center());
        });
    }
}

#[gpui_kit::test]
fn appearance_buttons_keep_their_hit_area_during_narrow_rail_motion(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(false));
    let dir = TempDir::new("appearance-motion");
    let svc = services_with_sidebar(&dir, um_desktop::config::SidebarMode::IconsOnly);
    let (mut window, app, _) = open_window(cx, svc, size(px(900.), px(850.)));
    let (point, toggle) = window.update(|view, cx| {
        view.render_frame(cx);
        view.click("nav-settings", cx);
        view.click("settings-nav-appearance", cx);
        view.render_frame(cx);
        let button = view.find("settings-sidebar-icons-button");
        assert!(button.visible());
        (
            button.bounds().center(),
            view.find("sidebar-toggle").bounds().center(),
        )
    });
    window.simulate_click(toggle, gpui_kit::Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let width = window.update(|view, cx| {
            view.render_frame(cx);
            let width = view.find("console-sidebar").bounds().size.width;
            let button = view.find("settings-sidebar-icons-button").bounds();
            assert!(
                button.contains(&point),
                "原点击位置 {point:?} 在侧栏宽度 {width:?} 时脱离按钮 {button:?}"
            );
            width
        });
        if width >= px(180.) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "侧栏未展开 {width:?}");
    }
    window.update(|_, cx| assert!(!app.read(cx).sidebar_collapsed()));
    window.simulate_click(point, gpui_kit::Modifiers::default());
    window.update(|view, cx| {
        view.render_frame(cx);
        assert!(app.read(cx).sidebar_collapsed());
        assert_eq!(view.find("console-sidebar").bounds().size.width, px(56.));
    });
}

#[gpui_kit::test]
fn changing_rail_width_keeps_appearance_actions_under_the_pointer(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("appearance-stable");
    let svc = services_with_sidebar(&dir, um_desktop::config::SidebarMode::IconsOnly);
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    window.update(|view, cx| {
        view.render_frame(cx);
        view.click("nav-settings", cx);
        view.click("settings-nav-appearance", cx);
        view.render_frame(cx);
        let before = view.find("settings-sidebar-icons-button").bounds();
        let color = view.find("settings-accent").bounds();
        assert!(view.find("settings-sidebar-icons-button").visible());
        view.click("sidebar-toggle", cx);
        view.render_frame(cx);
        let after = view.find("settings-sidebar-icons-button").bounds();
        let narrower = view.find("settings-accent").bounds();
        assert!(narrower.size.width < color.size.width);
        assert_eq!(
            after.center(),
            before.center(),
            "侧栏切换不应移开当前的设置选项"
        );
        assert_eq!(color.size.height, narrower.size.height);
        for id in [
            "look-swatch-rose",
            "settings-accent-system-button",
            "look-custom",
        ] {
            let item = view.find(id).bounds();
            assert!(item.left() >= narrower.left() && item.right() <= narrower.right());
            assert!(item.top() >= narrower.top() && item.bottom() <= narrower.bottom());
        }
    });
}

#[gpui_kit::test]
fn sidebar_controls_share_the_rail_and_leave_the_caption_free(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-top");
    let (mut window, _, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(1060.), px(420.)),
    );
    window.update(|w, cx| {
        w.render_frame(cx);
        let button = w.find("sidebar-toggle").bounds();
        let top = w.find("nav-overview").bounds();
        assert!(button.top() >= w.find("console-sidebar").bounds().top());
        assert!(button.bottom() <= top.top());
        assert!((button.center().x - top.left() - px(28.5)).abs() <= px(1.));
        assert!(
            w.find("nav-help").bounds().bottom() <= w.find("console-sidebar").bounds().bottom()
        );
        let grip = w.find("sidebar-resize").bounds();
        assert!(grip.size.width >= px(8.));
        assert!((grip.center().x - w.find("console-sidebar").bounds().right()).abs() <= px(1.));
    });
}

#[gpui_kit::test]
fn sidebar_edge_drag_keeps_the_grab_offset_and_double_click_resets(cx: &mut TestAppContext) {
    use gpui_kit::{point, InputEvent as _, MouseButton, MouseDownEvent, MouseUpEvent};
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-edge");
    let (mut window, _, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(1080.), px(680.)),
    );
    for dx in [3., -3.] {
        let at = window.update(|w, cx| {
            w.render_frame(cx);
            let rail = w.find("console-sidebar").bounds();
            point(rail.right() + px(dx), rail.center().y)
        });
        let moved = point(at.x + px(43.), at.y);
        window.simulate_mouse_move(at, None, Default::default());
        window.simulate_mouse_down(at, MouseButton::Left, Default::default());
        window.simulate_mouse_move(moved, Some(MouseButton::Left), Default::default());
        window.simulate_mouse_up(moved, MouseButton::Left, Default::default());
        window.simulate_mouse_move(at, None, Default::default());
        window.update(|w, cx| {
            w.render_frame(cx);
            assert_eq!(
                w.find("console-sidebar").bounds().size.width,
                px(223.),
                "edge {dx}"
            );
            let position = w.find("sidebar-resize").bounds().center();
            w.dispatch_event(
                MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                    click_count: 2,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            w.dispatch_event(
                MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                    click_count: 2,
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
            assert_eq!(w.find("console-sidebar").bounds().size.width, px(180.));
        });
    }
}

#[gpui_kit::test]
fn sidebar_marker_ignores_hover_and_tracks_both_groups_without_motion(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("gpui-rail-marker");
    let (mut window, _, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(1100.), px(720.)),
    );
    let verify = |w: &mut Window, cx: &mut gpui_kit::App, id: &str| {
        w.render_frame(cx);
        let bounds = w.find(id.to_owned()).bounds().scale(w.scale_factor());
        let rail = w.find("console-sidebar").bounds().scale(w.scale_factor());
        let count = w
            .painted_quads()
            .iter()
            .filter(|quad| {
                rail.contains(&quad.bounds.center())
                    && quad.bounds.size.width == px(3.).scale(w.scale_factor())
                    && quad.bounds.size.height == px(16.).scale(w.scale_factor())
                    && quad.background.as_solid() == Some(Theme::global(cx).primary)
            })
            .inspect(|quad| assert_eq!(quad.bounds.center().y, bounds.center().y))
            // The renderer tiles a rounded fill into disjoint masks with
            // identical bounds. Exactly one tile covers each marker's center.
            .filter(|quad| quad.content_mask.bounds.contains(&quad.bounds.center()))
            .count();
        assert_eq!(count, 1, "one marker inside {id}");
    };
    let target = window.update(|w, cx| {
        verify(w, cx, "nav-overview");
        w.find("nav-help").bounds().center()
    });
    window.simulate_mouse_move(target, None, Default::default());
    window.update(|w, cx| verify(w, cx, "nav-overview"));
    window.simulate_click(target, Default::default());
    window.update(|w, cx| verify(w, cx, "nav-help"));
}

#[gpui_kit::test]
fn sidebar_grip_appears_on_hover_and_stays_highlighted_during_drag(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-grip");
    let (mut window, _, _) = open_window(
        cx,
        services(&dir, LoadOutcome::Missing),
        size(px(1080.), px(680.)),
    );
    let grip = |window: &mut VisualTestContext, expected: Option<bool>| {
        window.update(|w, cx| {
            w.render_frame(cx);
            let grip = w.find("sidebar-resize").bounds();
            let position = grip.center();
            let ink = w
                .painted_quads()
                .iter()
                .find(|q| {
                    q.bounds.size == size(px(2.), px(32.)).scale(w.scale_factor())
                        && q.bounds.contains(&position.scale(w.scale_factor()))
                        && q.content_mask
                            .bounds
                            .contains(&position.scale(w.scale_factor()))
                })
                .and_then(|q| q.background.as_solid());
            assert_eq!(
                ink,
                expected.map(|dragging| if dragging {
                    Theme::global(cx).primary
                } else {
                    Theme::global(cx).muted_foreground
                })
            );
            position
        })
    };
    let position = grip(&mut window, None);
    window.simulate_mouse_move(position, None, Default::default());
    grip(&mut window, Some(false));
    window.simulate_mouse_down(position, gpui_kit::MouseButton::Left, Default::default());
    grip(&mut window, Some(true));
    let outside = gpui_kit::point(px(640.), position.y);
    window.simulate_mouse_move(
        outside,
        Some(gpui_kit::MouseButton::Left),
        Default::default(),
    );
    let clamped = grip(&mut window, Some(true));
    assert_eq!(clamped.x, px(256.));
    window.simulate_mouse_up(outside, gpui_kit::MouseButton::Left, Default::default());
    grip(&mut window, None);
}

#[gpui_kit::test]
fn sidebar_short_window_keeps_enlarged_account_and_every_page_reachable(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-rail-short");
    let svc = services(&dir, LoadOutcome::Missing);
    let mut config = svc.config_snapshot();
    config.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
    svc.store_config(&config);
    let (mut window, app, handle) = open_window(cx, svc, size(px(800.), px(420.)));
    let valid =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state":"valid"})).unwrap();
    app.update(cx, |this, cx| {
        this.handle_auth_notification(&valid, false, cx)
    });
    for width in [800., 540., 1060.] {
        window
            .cx
            .simulate_window_resize(handle, size(px(width), px(420.)));
        window.update(|w, cx| {
            w.render_frame(cx);
            let rail = w.find("console-sidebar").bounds();
            let mut below = rail.top();
            if let Some(button) = w.try_find("sidebar-toggle") {
                below = button.bounds().bottom();
            }
            for page in Page::ALL {
                let row = w.find(format!("nav-{}", page.key())).bounds();
                assert!(
                    row.top() >= below && row.size.height >= px(30.),
                    "{width} {page:?} {row:?} after {below:?}"
                );
                below = row.bottom();
            }
            let account = w.find("sidebar-account").bounds();
            assert!(
                account.top() >= below && account.bottom() <= rail.bottom(),
                "{width} {account:?} in {rail:?}"
            );
            if width >= 800. {
                assert!(w.find("sidebar-account-status").bounds().bottom() <= rail.bottom());
            }
        });
    }
}

#[gpui_kit::test]
fn five_second_poll_notifies_failed_request_without_a_control_token(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
    let dir = TempDir::new("poll-ledger-no-token");
    let services = services(&dir, LoadOutcome::Missing);
    services.paths.ensure_dirs().expect("instance directories");
    let mut config = services.config_snapshot();
    config.settings.notifications.0 = [true; 10];
    services.store_config(&config);
    let port = free_port();
    services.publish_gateway_status(running_status(&services, port));
    let request_id = "0123456789abcdef0123456789abcdef";
    std::fs::write(
        &services.paths.usage_log,
        format!(
            "{}\n",
            serde_json::json!({
                "time": "2100-01-01T00:00:00Z",
                "status": "upstream_unavailable",
                "request_id": request_id,
            })
        ),
    )
    .expect("fixture failed request");
    let (window, _, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.cx.executor().advance_clock(Duration::from_secs(5));
    window.cx.run_until_parked();

    let notices = window.cx.shown_system_notifications();
    assert!(
        notices
            .iter()
            .any(|notice| notice.tag == format!("request_failed:{request_id}")),
        "{notices:?}"
    );
}

#[gpui_kit::test]
fn same_port_poll_drops_late_auth_and_manual_notifications(cx: &mut TestAppContext) {
    for (auth_body, restart_same_port) in [
        (serde_json::json!({"state": "valid"}), false),
        (serde_json::json!({"state": "valid"}), true),
        (
            serde_json::json!({
                "state": "needs_login",
                "login": {"manual_reason": "umpass_prefill_missing"}
            }),
            true,
        ),
    ] {
        cx.update(gpui_kit::init);
        cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
        let dir = TempDir::new("poll-same-port-restart");
        let services = services(&dir, LoadOutcome::Missing);
        let mut config = services.config_snapshot();
        config.settings.notifications.0 = [true; 10];
        services.store_config(&config);
        services.set_paused(restart_same_port);
        write_control_token(&services);
        let server = PollGateway::start(Arc::clone(&services), auth_body, restart_same_port);
        let port = server.port();
        let (mut window, _, _) = open_window(cx, Arc::clone(&services), size(px(1060.), px(720.)));
        services.publish_gateway_status(running_status(&services, port));
        window.cx.executor().advance_clock(Duration::from_secs(5));
        let started = Instant::now();
        window.cx.executor().tick();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "轮询不应等待超时"
        );
        assert!(server.responded(), "旧实例响应必须已交付");
        assert_eq!(server.restarted(), restart_same_port);
        window.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.try_find("sidebar-account-status").is_some(),
                !restart_same_port
            );
        });
        let notices = window.cx.shown_system_notifications();
        let manual = notices
            .iter()
            .any(|notice| notice.tag.starts_with("um-desktop-manual-takeover"));
        assert!(!manual, "{notices:?}");
        assert!(!notices.iter().any(|notice| notice.tag == "auth_restored"));
    }
}

#[gpui_kit::test]
fn same_port_restart_never_turns_old_logging_in_into_auth_recovery(cx: &mut TestAppContext) {
    for (restart_same_port, expected_restored) in [(true, false), (false, true)] {
        cx.update(gpui_kit::init);
        cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
        let dir = TempDir::new("poll-auth-recovery");
        let services = services(&dir, LoadOutcome::Missing);
        let mut config = services.config_snapshot();
        config.settings.notifications.0 = [true; 10];
        services.store_config(&config);
        services.set_paused(true);
        write_control_token(&services);
        let server = PollGateway::start_sequence(
            Arc::clone(&services),
            vec![
                (serde_json::json!({"state": "logging_in"}), false),
                (serde_json::json!({"state": "valid"}), restart_same_port),
            ],
        );
        let port = server.port();
        let (window, _, _) = open_window(cx, Arc::clone(&services), size(px(1060.), px(720.)));
        services.publish_gateway_status(running_status(&services, port));
        window.cx.executor().advance_clock(Duration::from_secs(5));
        for _ in 0..128 {
            window.cx.executor().tick();
            if server.requests() >= 1 {
                break;
            }
        }
        assert_eq!(server.requests(), 1);
        window.cx.run_until_parked();
        window.cx.executor().advance_clock(Duration::from_secs(5));
        for _ in 0..128 {
            window.cx.executor().tick();
            if server.requests() >= 2 {
                break;
            }
        }
        assert_eq!(server.requests(), 2);
        window.cx.run_until_parked();
        let notices = window.cx.shown_system_notifications();
        assert_eq!(
            notices.iter().any(|notice| notice.tag == "auth_restored"),
            expected_restored,
            "{notices:?}"
        );
    }
}

#[gpui_kit::test]
fn same_port_restart_does_not_join_old_logging_in_with_new_valid(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
    let dir = TempDir::new("notice-same-port-restart");
    let services = services(&dir, LoadOutcome::Missing);
    let mut config = services.config_snapshot();
    config.settings.notifications.0 = [true; 10];
    services.store_config(&config);
    let (window, app, _) = open_window(cx, Arc::clone(&services), size(px(1060.), px(720.)));
    services.publish_gateway_status(running_status(&services, 7999));
    let logging_in =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state": "logging_in"}))
            .unwrap();
    let valid =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state": "valid"})).unwrap();
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&logging_in, true, cx);
    });
    services.publish_gateway_status(running_status(&services, 7999));
    app.update(cx, |app, cx| {
        assert!(app.handle_auth_notification(&valid, true, cx).is_none());
    });
    assert!(!window
        .cx
        .shown_system_notifications()
        .iter()
        .any(|notice| notice.tag == "auth_restored"));
}

#[gpui_kit::test]
fn same_instance_logging_in_to_valid_still_posts_auth_restored(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
    let dir = TempDir::new("notice-same-instance");
    let services = services(&dir, LoadOutcome::Missing);
    let mut config = services.config_snapshot();
    config.settings.notifications.0 = [true; 10];
    services.store_config(&config);
    let (window, app, _) = open_window(cx, Arc::clone(&services), size(px(1060.), px(720.)));
    services.publish_gateway_status(running_status(&services, 7999));
    let logging_in =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state": "logging_in"}))
            .unwrap();
    let valid =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state": "valid"})).unwrap();
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&logging_in, true, cx);
        app.handle_auth_notification(&valid, true, cx);
    });
    assert!(window
        .cx
        .shown_system_notifications()
        .iter()
        .any(|notice| notice.tag == "auth_restored"));
}

#[gpui_kit::test]
fn auth_notification_deduplication_is_scoped_to_the_instance(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
    let dir = TempDir::new("notice-instance-dedupe");
    let services = services(&dir, LoadOutcome::Missing);
    let mut config = services.config_snapshot();
    config.settings.notifications.0 = [true; 10];
    services.store_config(&config);
    let (window, app, _) = open_window(cx, Arc::clone(&services), size(px(1060.), px(720.)));
    services.publish_gateway_status(running_status(&services, 7999));
    let manual = um_desktop::account::AuthStatus::parse(&serde_json::json!({
        "state": "needs_login",
        "login": {"manual_reason": "umpass_prefill_missing"}
    }))
    .unwrap();
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&manual, true, cx);
        app.handle_auth_notification(&manual, true, cx);
    });
    services.publish_gateway_status(running_status(&services, 7999));
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&manual, true, cx);
    });
    let count = window
        .cx
        .shown_system_notifications()
        .iter()
        .filter(|notice| notice.tag.starts_with("um-desktop-manual-takeover"))
        .count();
    assert_eq!(count, 2);
}

#[gpui_kit::test]
fn an_old_poll_cannot_clear_new_instance_auth(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
    let dir = TempDir::new("poll-old-writeback");
    let services = services(&dir, LoadOutcome::Missing);
    let mut config = services.config_snapshot();
    config.settings.notifications.0 = [true; 10];
    services.store_config(&config);
    services.set_paused(true);
    write_control_token(&services);
    let server = DelayedPollGateway::start(Arc::clone(&services));
    let port = server.port();
    let (mut window, app, _) = open_window(cx, Arc::clone(&services), size(px(1060.), px(720.)));
    services.publish_gateway_status(running_status(&services, port));
    window.cx.executor().advance_clock(Duration::from_secs(5));
    for _ in 0..128 {
        window.cx.executor().tick();
        if server.seen() {
            break;
        }
    }
    assert!(server.seen());

    services.publish_gateway_status(running_status(&services, port));
    let failed = um_desktop::account::AuthStatus::parse(
        &serde_json::json!({"state": "failed", "error": "fixture"}),
    )
    .unwrap();
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&failed, true, cx);
    });
    server.release();
    let started = Instant::now();
    while !server.responded() && started.elapsed() < Duration::from_secs(2) {
        window.cx.executor().tick();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(server.responded());
    for _ in 0..128 {
        window.cx.executor().tick();
    }
    window.cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("login-banner").is_some());
    });
}

#[gpui_kit::test]
fn new_instance_auth_failure_clears_old_valid_account_to_unknown(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
    let dir = TempDir::new("poll-new-instance-failure");
    let services = services(&dir, LoadOutcome::Missing);
    let mut config = services.config_snapshot();
    config.settings.notifications.0 = [true; 10];
    services.store_config(&config);
    services.set_paused(true);
    write_control_token(&services);
    let server = PollGateway::start_failing_auth(Arc::clone(&services));
    let port = server.port();
    let (mut window, app, _) = open_window(cx, Arc::clone(&services), size(px(1060.), px(720.)));
    services.publish_gateway_status(running_status(&services, port));
    let valid =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state": "valid"})).unwrap();
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&valid, false, cx);
    });
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sidebar-account-status").label(),
            Some("已登录")
        );
    });

    services.publish_gateway_status(running_status(&services, port));
    window.cx.executor().advance_clock(Duration::from_secs(5));
    for _ in 0..128 {
        window.cx.executor().tick();
        if server.requests() >= 1 {
            break;
        }
    }
    assert_eq!(server.requests(), 1);
    window.cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sidebar-account-status").label(),
            Some("状态未知")
        );
    });
}

#[gpui_kit::test]
fn old_instance_auth_failure_cannot_clear_new_valid_account(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_app_identity("Chat2API.UmDesktop", "Chat2API 本机控制台"));
    let dir = TempDir::new("poll-old-instance-failure");
    let services = services(&dir, LoadOutcome::Missing);
    let mut config = services.config_snapshot();
    config.settings.notifications.0 = [true; 10];
    services.store_config(&config);
    services.set_paused(true);
    write_control_token(&services);
    let server = DelayedPollGateway::start_failing_auth(Arc::clone(&services));
    let port = server.port();
    let (mut window, app, _) = open_window(cx, Arc::clone(&services), size(px(1060.), px(720.)));
    services.publish_gateway_status(running_status(&services, port));
    window.cx.executor().advance_clock(Duration::from_secs(5));
    for _ in 0..128 {
        window.cx.executor().tick();
        if server.seen() {
            break;
        }
    }
    assert!(server.seen());

    services.publish_gateway_status(running_status(&services, port));
    let valid =
        um_desktop::account::AuthStatus::parse(&serde_json::json!({"state": "valid"})).unwrap();
    app.update(cx, |app, cx| {
        app.handle_auth_notification(&valid, false, cx);
    });
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sidebar-account-status").label(),
            Some("已登录")
        );
    });

    server.release();
    let started = Instant::now();
    while !server.responded() && started.elapsed() < Duration::from_secs(2) {
        window.cx.executor().tick();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(server.responded());
    for _ in 0..128 {
        window.cx.executor().tick();
    }
    window.cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sidebar-account-status").label(),
            Some("已登录")
        );
    });
}

#[gpui_kit::test]
fn cold_start_without_gateway_keeps_unknown_account_state(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("poll-cold-start");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, _, _) = open_window(cx, Arc::clone(&services), size(px(1060.), px(720.)));
    window.cx.executor().advance_clock(Duration::from_secs(5));
    window.cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sidebar-account-status").is_none());
        window.click("nav-settings", cx);
        window.click("settings-nav-login", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("settings-account-state-label").label(),
            Some("登录状态未知")
        );
        assert!(window.try_find("settings-account-on-demand").is_none());
        assert!(window.try_find("settings-account-manual").is_none());
    });
    assert!(window.cx.shown_system_notifications().is_empty());
}

#[gpui_kit::test]
fn failed_update_keeps_the_restored_shell_interactive_until_the_notice_is_dismissed(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("update-recovery");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("update-restored-notice").is_none());
        app.update(cx, |app, cx| {
            app.show_update_notice("更新未完成，已重新打开原版本", cx)
        });
        w.render_frame(cx);
        assert!(w.find("update-restored-notice").visible());
        w.click("nav-settings", cx);
        w.render_frame(cx);
        assert!(w.find("settings-nav-about").visible());
        assert!(w.find("update-restored-notice").visible());
        w.click("dismiss-update-notice", cx);
        w.render_frame(cx);
        assert!(w.try_find("update-restored-notice").is_none());
        assert!(w.find("settings-nav-about").visible());
    });
}

#[gpui_kit::test]
fn about_update_controls_do_not_reach_github_from_an_unpacked_test_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("about-offline");
    let services = services(&dir, LoadOutcome::Missing);
    let settings = services.config_path.clone();
    let (mut window, _, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("nav-settings", cx);
        w.click("settings-nav-about", cx);
        w.render_frame(cx);
        assert!(w.find("updates-check").visible());
        assert!(w.find("updates-channel").visible());
        assert!(w.find("updates-automatic").visible());
        assert!(w.try_find("updates-install").is_none());
        assert!(w.try_find("updates-banner").is_none());
    });
    if let Some(path) = settings {
        assert!(!path.with_file_name("updates.json").exists());
    }
}
