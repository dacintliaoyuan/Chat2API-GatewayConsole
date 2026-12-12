//! Window-level tests for the GPUI Kit console base (#169).

#[path = "common/account_dialog.rs"]
mod account_dialog;
mod common;

use std::sync::{Arc, Mutex};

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
use um_desktop::gateway::{GatewayState, GatewayStatus, InstancePaths};
use um_desktop::shell::{ShellAction, ShellEvent};

fn services(dir: &TempDir, credentials: LoadOutcome) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let status = GatewayStatus {
        state: GatewayState::Stopped,
        port: 7999,
        base_url: paths.base_url(7999),
        supervision_log: paths.supervision_log.clone(),
    };
    Arc::new(Services::new(
        paths,
        None,
        DesktopConfig {
            model_api_port: 0,
            intro_dismissed: true,
            ..Default::default()
        },
        credentials,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ))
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
fn collapsing_the_sidebar_keeps_icons_and_navigation(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-sidebar");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, app, _) = open_window(cx, services, size(px(1060.), px(720.)));
    window.update(|window, cx| {
        window.render_frame(cx);
        let expanded = window.find("console-sidebar");
        assert!(
            expanded.bounds().size.width >= px(195.) && expanded.bounds().size.width <= px(197.),
            "展开侧栏保持 196px，实际 {:?}",
            expanded.bounds().size.width
        );
        window.click("sidebar-toggle", cx);
        assert!(app.read(cx).sidebar_collapsed());
        let collapsed = window.find("console-sidebar");
        assert!(
            collapsed.bounds().size.width >= px(83.) && collapsed.bounds().size.width <= px(85.),
            "仅图标侧栏保持 84px，实际 {:?}",
            collapsed.bounds().size.width
        );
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
            sidebar.bounds().size.width >= px(83.) && sidebar.bounds().size.width <= px(85.),
            "540×420 窄窗自动收起为 84px，实际 {:?}",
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
fn theme_modes_switch_between_dark_light_and_system(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("gpui-theme");
    let services = services(&dir, LoadOutcome::Missing);
    let (mut window, _app, _) = open_window(cx, services, size(px(1060.), px(720.)));

    cx.update(|cx| theme::apply_theme_mode(ThemeMode::Dark, None, cx));
    assert!(cx.update(|cx| Theme::global(cx).is_dark()));
    window.update(|window, cx| window.render_frame(cx));

    cx.update(|cx| theme::apply_theme_mode(ThemeMode::Light, None, cx));
    assert!(!cx.update(|cx| Theme::global(cx).is_dark()));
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
        assert_eq!(login.label(), Some("尚未登录"));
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
        assert!(w
            .find("login-storage")
            .label()
            .unwrap()
            .contains("本机明文"));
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
        assert!(w
            .find("login-storage")
            .label()
            .unwrap()
            .contains("不保存密码"));
        w.click("login-submit", cx);
        assert!(w.find("login-error").label().unwrap().contains("网关"));
        assert!(!um_desktop::account::credentials_path(dir.path()).exists());
    });
}
