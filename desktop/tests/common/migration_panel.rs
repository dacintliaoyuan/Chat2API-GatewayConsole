//! 设置迁移只使用隔离目录。测试端口后端不启动任何生产实例。
use super::*;

fn panel(
    cx: &mut TestAppContext,
    dir: &TempDir,
) -> (VisualTestContext, Arc<Services>, Arc<FakePortSwitch>) {
    cx.update(gpui_kit::init);
    let cfg = DesktopConfig {
        intro_dismissed: true,
        ..Default::default()
    };
    let path = dir.path().join("desktop.json");
    config::save_to(&path, &cfg).unwrap();
    let switch = Arc::new(FakePortSwitch::new(PortSwitch::Rejected {
        from: cfg.model_api_port,
        to: 7998,
        reason: "端口冲突".into(),
    }));
    let svc = services(dir, Some(path), cfg, LoadOutcome::Missing);
    let (mut window, _) = open_page(
        cx,
        svc.clone(),
        sources(
            Arc::new(FakeAuth::new(Err("未连接".into()), Err("未连接".into()))),
            Arc::new(FakeAccess {
                payload: Err("未连接".into()),
            }),
            switch.clone(),
            Arc::new(FakePortProbe {
                occupied: HashSet::new(),
            }),
            Arc::new(FakeLoginLaunch::new(false)),
        ),
    );
    render(&mut window);
    act(&mut window, "settings-nav-advanced");
    (window, svc, switch)
}

fn act(window: &mut VisualTestContext, id: &'static str) {
    click(window, id);
    window.cx.run_until_parked();
    render(window);
}

fn enter_path(window: &mut VisualTestContext, path: &Path) {
    click(window, "migration-file");
    window.update(|w, cx| w.input(&path.display().to_string(), cx));
    window.cx.run_until_parked();
    render(window);
}

#[gpui_kit::test]
fn migration_preview_can_be_cancelled_before_persisting_only_confirmed_choices(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new("preview-settings");
    let (mut window, svc, switch) = panel(cx, &dir);
    let original = svc.config_snapshot();
    let path = svc.config_path.as_ref().unwrap();
    act(&mut window, "migration-export");
    let out = svc.paths.instance_dir.join("exports/desktop-settings.json");
    assert!(out.is_file());
    assert!(label(&mut window, "migration-status")
        .unwrap()
        .contains("已导出"));
    let source = dir.path().join("new.json");
    let mut candidate = DesktopConfig {
        theme: ThemeMode::Dark,
        ..Default::default()
    };
    um_desktop::config_migration::export_to(&source, &candidate).unwrap();
    enter_path(&mut window, &source);
    act(&mut window, "migration-preview");
    assert!(label(&mut window, "migration-change-0")
        .unwrap()
        .contains("主题"));
    assert_eq!(svc.config_snapshot(), original);
    act(&mut window, "migration-cancel");
    assert_eq!(
        load_config(path),
        ConfigLoadOutcome::Loaded(original.clone())
    );
    assert!(window.update(|w, _| w.try_find("migration-apply").is_none()));
    act(&mut window, "migration-preview");
    act(&mut window, "migration-apply");
    candidate.intro_dismissed = original.intro_dismissed;
    assert_eq!(svc.config_snapshot(), candidate);
    assert_eq!(load_config(path), ConfigLoadOutcome::Loaded(candidate));
    assert_eq!(switch.calls(), 0);
    act(&mut window, "migration-preview");
    assert!(label(&mut window, "migration-status")
        .unwrap()
        .contains("一致"));
}

#[gpui_kit::test]
fn migration_invalid_input_and_port_conflict_keep_the_previous_settings(cx: &mut TestAppContext) {
    let dir = TempDir::new("invalid-settings");
    let (mut window, svc, switch) = panel(cx, &dir);
    let current = svc.config_snapshot();
    let file = dir.path().join("new.json");
    std::fs::write(&file, b"{bad").unwrap();
    enter_path(&mut window, &file);
    act(&mut window, "migration-preview");
    assert!(label(&mut window, "migration-status")
        .unwrap()
        .contains("失败"));
    assert!(window.update(|w, _| w.try_find("migration-apply").is_none()));
    let candidate = DesktopConfig {
        model_api_port: free_port(),
        theme: ThemeMode::Light,
        ..current.clone()
    };
    std::fs::write(
        &file,
        um_desktop::config_migration::export_json(&candidate).unwrap(),
    )
    .unwrap();
    act(&mut window, "migration-preview");
    act(&mut window, "migration-apply");
    assert_eq!(switch.calls(), 1);
    assert!(label(&mut window, "migration-status")
        .unwrap()
        .contains("端口冲突"));
    assert_eq!(svc.config_snapshot(), current);
    assert_eq!(
        load_config(svc.config_path.as_ref().unwrap()),
        ConfigLoadOutcome::Loaded(current)
    );
}

#[gpui_kit::test]
fn migration_refuses_stale_changes_and_keeps_memory_after_a_failed_write(cx: &mut TestAppContext) {
    let dir = TempDir::new("stale-settings");
    let (mut window, svc, switch) = panel(cx, &dir);
    let path = dir.path().join("new.json");
    let incoming = DesktopConfig {
        theme: ThemeMode::Dark,
        ..Default::default()
    };
    um_desktop::config_migration::export_to(&path, &incoming).unwrap();
    enter_path(&mut window, &path);
    act(&mut window, "migration-preview");
    let mut latest = svc.config_snapshot();
    latest.settings.compact = true;
    svc.save_config(&latest).unwrap();
    act(&mut window, "migration-apply");
    assert!(label(&mut window, "migration-status")
        .unwrap()
        .contains("过期"));
    assert_eq!(svc.config_snapshot(), latest);
    act(&mut window, "migration-preview");
    let target = svc.config_path.as_ref().unwrap();
    let backup = dir.path().join("old.json");
    std::fs::rename(target, &backup).unwrap();
    std::fs::create_dir(target).unwrap();
    act(&mut window, "migration-apply");
    assert!(label(&mut window, "migration-status")
        .unwrap()
        .contains("失败"));
    assert_eq!(svc.config_snapshot(), latest);
    assert_eq!(load_config(&backup), ConfigLoadOutcome::Loaded(latest));
    assert_eq!(switch.calls(), 0);
}
