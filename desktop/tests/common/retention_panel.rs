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
        w.cx.run_until_parked();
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

#[gpui_kit::test]
fn saving_a_capture_duration_updates_the_attached_gateway_without_starting_capture(
    cx: &mut TestAppContext,
) {
    use um_desktop::capture::CaptureClient;
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("retention-sync");
    let path = dir.path().join("desktop.json");
    let svc = services(
        &dir,
        Some(path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    write_control_token(&dir);
    let upstream = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = um_gateway::GatewayServer::start(um_gateway::GatewayConfig {
        candidate: true,
        desktop_instance: true,
        role: um_gateway::Role::Local,
        upstream_base_url: format!("http://{}", upstream.local_addr().unwrap()),
        control_token_file: Some(svc.paths.control_token.clone()),
        capture_dir: Some(svc.paths.capture_dir.clone()),
        ..Default::default()
    })
    .unwrap();
    // Auth reads are unrelated here. No upstream is served by this fixture.
    drop(upstream);
    svc.set_port(gateway.addr().port());
    svc.gateway.lock().unwrap().state = GatewayState::Running {
        ownership: um_desktop::gateway::Ownership::Managed,
    };
    let client = CaptureClient::new(svc.base_url(), svc.control_token().unwrap());
    assert_eq!(client.state().unwrap().retention_hours, 24);
    let (mut w, _) = open_sized_page(cx, svc.clone(), isolated_sources(), 1060., 2300.);
    render(&mut w);
    click(&mut w, "settings-nav-data");
    w.cx.run_until_parked();
    render(&mut w);
    let save = |w: &mut VisualTestContext, text: &str| {
        click(w, "edit-keep-bodies");
        render(w);
        click(w, "keep-duration");
        w.update(|w, cx| {
            w.press("ctrl-a", cx);
            w.input(text, cx);
        });
        click(w, "keep-apply");
        w.cx.run_until_parked();
        render(w);
    };
    save(&mut w, "48");
    assert_eq!(client.state().unwrap().retention_hours, 48);
    assert!(!client.state().unwrap().active);
    let ConfigLoadOutcome::Loaded(loaded) = config::load_from(&path) else {
        panic!("配置应可重开")
    };
    assert_eq!(loaded.retention.content_capture_hours, 48);
    std::fs::remove_file(&svc.paths.control_token).unwrap();
    save(&mut w, "36");
    assert!(label(&mut w, "retention-feedback")
        .unwrap()
        .contains("已保存"));
    assert!(label(&mut w, "retention-feedback")
        .unwrap()
        .contains("未同步"));
    assert_eq!(svc.config_snapshot().retention.content_capture_hours, 36);
    assert_eq!(client.state().unwrap().retention_hours, 48);
}

#[test]
fn damaged_settings_do_not_trigger_destructive_automatic_defaults() {
    use um_desktop::retention::RetentionCategory;
    let dir = TempDir::new("retention-invalid-settings");
    let path = dir.path().join("desktop.json");
    let svc = services(
        &dir,
        Some(path.clone()),
        DesktopConfig::default(),
        LoadOutcome::Missing,
    );
    svc.paths.ensure_dirs().unwrap();
    let row = "{\"time\":\"2001-01-01T00:00:00Z\",\"event\":\"keep\"}\n";
    std::fs::write(&svc.paths.service_log, row).unwrap();
    std::fs::write(&path, "{").unwrap();
    let result =
        svc.cleanup_retention_at(1_800_000_000_000, &[RetentionCategory::RuntimeLogs], false);
    assert!(result.is_err());
    assert_eq!(
        std::fs::read_to_string(&svc.paths.service_log).unwrap(),
        row
    );
}
