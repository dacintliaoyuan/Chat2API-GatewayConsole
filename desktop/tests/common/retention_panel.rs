use super::*;

#[gpui_kit::test]
fn duration_changes_are_checked_and_clear_requires_consent(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("retention-panel");
    let path = dir.path().join("desktop.json");
    let svc = services(
        &dir,
        Some(path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    let (mut w, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1060., 2100.);
    render(&mut w);
    click(&mut w, "settings-nav-data");
    w.cx.run_until_parked();
    render(&mut w);
    for (id, value) in [
        ("keep-usage", "长期"),
        ("keep-requests", "长期"),
        ("keep-models", "长期"),
        ("keep-logs", "30 天"),
        ("keep-rounds", "90 天"),
        ("keep-bodies", "24 小时"),
    ] {
        assert!(label(&mut w, id).unwrap().contains(value), "{id}");
    }
    click(&mut w, "edit-keep-bodies");
    render(&mut w);
    let edit = |w: &mut VisualTestContext, value: &str| {
        click(w, "keep-duration");
        w.update(|w, cx| {
            w.press("ctrl-a", cx);
            w.input(value, cx);
        });
        click(w, "keep-apply");
        render(w);
    };
    edit(&mut w, "0");
    assert!(!path.exists());
    assert!(label(&mut w, "retention-feedback")
        .unwrap()
        .contains("小时"));
    edit(&mut w, "12");
    assert!(label(&mut w, "keep-bodies").unwrap().contains("12 小时"));
    assert_eq!(svc.config_snapshot().retention.content_capture_hours, 12);
    let ConfigLoadOutcome::Loaded(saved) = config::load_from(&path) else {
        panic!("配置应可重开");
    };
    assert_eq!(saved.retention.content_capture_hours, 12);
    click(&mut w, "clear-logs");
    render(&mut w);
    assert!(label(&mut w, "clear-scope").unwrap().contains("运行日志"));
    click(&mut w, "clear-cancel");
    render(&mut w);
    w.update(|w, _| assert!(w.try_find("clear-confirm").is_none()));
    assert_eq!(config::load_from(&path), ConfigLoadOutcome::Loaded(saved));
}

#[gpui_kit::test]
fn clearing_one_category_notifies_readers_and_keeps_newer_records(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("retention-confirm");
    let svc = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    svc.paths.ensure_dirs().unwrap();
    let path = &svc.paths.service_log;
    let old = "{\"time\":\"2001-01-01T00:00:00Z\",\"event\":\"old\"}\n";
    let later = "{\"time\":\"2099-01-01T00:00:00Z\",\"event\":\"later\"}\n";
    std::fs::write(path, old).unwrap();
    std::fs::write(&svc.paths.login_history, old).unwrap();
    let (mut w, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1060., 2100.);
    render(&mut w);
    let act = |w: &mut VisualTestContext, id: &'static str| {
        click(w, id);
        w.cx.run_until_parked();
        render(w);
    };
    act(&mut w, "settings-nav-data");
    act(&mut w, "clear-logs");
    assert_eq!(std::fs::read_to_string(path).unwrap(), old);
    std::fs::write(path, format!("{old}{later}")).unwrap();
    act(&mut w, "clear-confirm");
    assert_eq!(std::fs::read_to_string(path).unwrap(), later);
    assert_eq!(
        std::fs::read_to_string(&svc.paths.login_history).unwrap(),
        old
    );
    assert_eq!(svc.retention_generation(), 1);
    assert!(label(&mut w, "retention-feedback")
        .unwrap()
        .contains("已清理"));
}

#[gpui_kit::test]
fn startup_cleanup_failure_is_visible_even_when_no_records_were_removed(cx: &mut TestAppContext) {
    use um_desktop::retention::RetentionCategory;
    cx.update(gpui_kit::init);
    let dir = TempDir::new("startup-retention-error");
    let svc = services(
        &dir,
        Some(dir.path().join("desktop.json")),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    svc.retention
        .record_failure(&[RetentionCategory::RuntimeLogs], "文件暂时不可写");
    assert_eq!(svc.retention_generation(), 0);
    let (mut w, _) = open_sized_page(cx, svc, isolated_sources(), 1060., 2100.);
    render(&mut w);
    click(&mut w, "settings-nav-data");
    w.cx.run_until_parked();
    render(&mut w);
    assert!(label(&mut w, "retention-auto-warning")
        .unwrap()
        .contains("文件暂时不可写"));
}
