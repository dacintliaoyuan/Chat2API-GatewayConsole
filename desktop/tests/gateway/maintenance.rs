use super::*;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Context, Entity, TestAppContext, VisualTestContext,
    Window,
};
use um_desktop::account::LoadOutcome;
use um_desktop::app::services::Services;
use um_desktop::app::ConsoleApp;
use um_desktop::config::DesktopConfig;

fn open(
    cx: &mut TestAppContext,
    supervisor: GatewaySupervisor,
) -> (VisualTestContext, Entity<ConsoleApp>) {
    cx.update(gpui_kit::init);
    let services = Arc::new(Services::new(
        supervisor.paths().clone(),
        None,
        DesktopConfig {
            model_api_port: supervisor.port(),
            intro_dismissed: true,
            ..Default::default()
        },
        LoadOutcome::Missing,
        Arc::new(Mutex::new(supervisor.status())),
        Arc::new(Mutex::new(Some(supervisor))),
    ));
    let mut app = None;
    let window = cx.open_window(
        size(px(1060.), px(720.)),
        |window: &mut Window, cx: &mut Context<Root>| {
            let entity = cx.new(|cx| ConsoleApp::new(window, cx, services));
            entity.update(cx, |app, cx| app.refresh_overview_at(1796875200000, cx));
            app = Some(entity.clone());
            Root::new(entity, window, cx)
        },
    );
    let handle: AnyWindowHandle = window.into();
    let mut window = VisualTestContext::from_window(handle, cx);
    render(&mut window);
    (window, app.unwrap())
}

fn running(world: &FakeWorld, dir: &TempDir) -> GatewaySupervisor {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut supervisor = world.supervisor(dir, port);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::Running { .. }
    ));
    supervisor
}

fn render(window: &mut VisualTestContext) {
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
}

fn click(window: &mut VisualTestContext, id: &'static str) {
    window.update(|window, cx| window.click(id, cx));
    render(window);
}

fn label(window: &mut VisualTestContext, id: &'static str) -> String {
    window.update(|window, _| window.find(id).label().unwrap().to_string())
}

#[gpui_kit::test]
fn maintenance_stop_offers_wait_by_default_and_can_be_declined(cx: &mut TestAppContext) {
    let dir = TempDir::new("stop-decline");
    let world = FakeWorld::new();
    let (mut window, _) = open(cx, running(&world, &dir));
    *world.http.drain_counts.lock().unwrap() = [2].into();
    click(&mut window, "overview-maintenance-toggle-button");
    click(&mut window, "overview-maintenance-action-3-button");
    click(&mut window, "overview-maintenance-confirm-3-button");
    assert!(world.http.shutdown_calls().is_empty(), "不能直接停止");
    assert!(label(&mut window, "maintenance-impact").contains("2 个"));
    assert!(label(&mut window, "maintenance-impact").contains("截断"));
    assert_eq!(label(&mut window, "maintenance-choice"), "等待请求完成");
    assert_eq!(label(&mut window, "maintenance-apply"), "停止网关");
    click(&mut window, "maintenance-cancel");
    assert!(world.http.shutdown_calls().is_empty());
    assert!(window.update(|window, _| window.try_find("maintenance-impact").is_none()));
}

#[path = "maintenance/stream.rs"]
mod stream;

#[gpui_kit::test]
fn maintenance_waiting_can_be_cancelled_without_shutdown(cx: &mut TestAppContext) {
    let dir = TempDir::new("stop-cancel");
    let world = FakeWorld::new();
    let (mut window, _) = open(cx, running(&world, &dir));
    *world.http.drain_counts.lock().unwrap() = [2, 1, 0].into();
    for id in [
        "overview-maintenance-toggle-button",
        "overview-maintenance-action-3-button",
        "overview-maintenance-confirm-3-button",
        "maintenance-apply",
    ] {
        click(&mut window, id);
    }
    assert!(label(&mut window, "maintenance-progress").contains("1 个"));
    click(&mut window, "maintenance-cancel");
    window
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(1));
    render(&mut window);
    assert!(world.http.shutdown_calls().is_empty());
    assert_eq!(
        world.http.drain_calls.lock().unwrap().last(),
        Some(&DrainAction::Cancel)
    );
}

#[gpui_kit::test]
fn explicit_interrupt_stops_the_owned_gateway(cx: &mut TestAppContext) {
    let dir = TempDir::new("stop-force");
    let world = FakeWorld::new();
    let (mut window, _) = open(cx, running(&world, &dir));
    *world.http.drain_counts.lock().unwrap() = [1].into();
    for id in [
        "overview-maintenance-toggle-button",
        "overview-maintenance-action-3-button",
        "overview-maintenance-confirm-3-button",
        "maintenance-force",
    ] {
        click(&mut window, id);
    }
    assert_eq!(world.http.shutdown_calls().len(), 1);
    assert_eq!(
        *world.http.drain_calls.lock().unwrap(),
        [DrainAction::Wait, DrainAction::Cancel]
    );
}
