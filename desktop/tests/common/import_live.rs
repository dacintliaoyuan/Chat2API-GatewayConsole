use super::*;
use um_desktop::config::{self, LoadOutcome as ConfigLoad};
use um_desktop::config_migration::export_to;

fn act(w: &mut VisualTestContext, id: &'static str) {
    w.cx.run_until_parked();
    w.update(|w, cx| {
        w.render_frame(cx);
        w.click(id, cx);
    });
    w.cx.run_until_parked();
    w.update(|w, cx| w.render_frame(cx));
}

#[gpui_kit::test]
fn imported_preferences_reach_the_open_request_page_and_the_next_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("live-import");
    let svc = services(&dir, LoadOutcome::Missing);
    let mut config = svc.config_snapshot();
    let path = svc.config_path.as_ref().unwrap().clone();
    config.settings.request_chart_collapsed = Some(true);
    config.settings.request_result = config::RequestResult::Failed;
    config.settings.request_range = config::TimeRange::All;
    let file = export_to(&dir.path().join("preferences.json"), &config).unwrap();
    let bounds = size(px(1060.), px(1100.));
    let (mut w, _, _) = open_window(cx, svc, bounds);
    act(&mut w, "nav-requests");
    w.update(|w, _| assert_eq!(w.find("requests-chart-state").label(), Some("已展开")));
    for id in ["nav-settings", "settings-nav-advanced", "migration-file"] {
        act(&mut w, id);
    }
    w.update(|w, cx| w.input(&file.display().to_string(), cx));
    act(&mut w, "migration-preview");
    act(&mut w, "migration-apply");
    w.update(|w, _| {
        assert!(w
            .find("migration-status")
            .label()
            .unwrap()
            .contains("设置已导入"))
    });
    act(&mut w, "nav-requests");
    w.update(|w, _| assert_eq!(w.find("requests-chart-state").label(), Some("已收起")));
    act(&mut w, "requests-chart-toggle");
    let ConfigLoad::Loaded(after) = config::load_from(&path) else {
        panic!("未保存图表选择");
    };
    assert_eq!(after.settings.request_chart_collapsed, Some(false));
    act(&mut w, "requests-chart-toggle");
    let ConfigLoad::Loaded(after) = config::load_from(&path) else {
        panic!("无法读取设置");
    };
    let next = services(&dir, LoadOutcome::Missing);
    next.store_config(&after);
    let (mut w, _, _) = open_window(cx, next, bounds);
    act(&mut w, "nav-requests");
    w.update(|w, _| assert_eq!(w.find("requests-chart-state").label(), Some("已收起")));
}
