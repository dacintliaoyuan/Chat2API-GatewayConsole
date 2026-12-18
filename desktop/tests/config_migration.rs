mod common;

use common::TempDir;
use serde_json::Value;
use std::cell::Cell;
use std::path::PathBuf;
use um_desktop::config::{
    self, AccentMode, AutoRefresh, BackgroundTint, DarkStyle, DesktopConfig, LogLevels, LogRange,
    Look, Material, MotionPreference, RequestResult, Settings, SidebarMode, ThemeMode, TimeRange,
};

const LOCAL_ONLY: &[&str] = &[
    "request_search",
    "log_keyword",
    "export_dir",
    "launch_at_login",
];

fn ordinary_config() -> DesktopConfig {
    DesktopConfig {
        model_api_port: 8123,
        intro_dismissed: false,
        tray_hint_seen: false,
        retention: Default::default(),
        theme: ThemeMode::Dark,
        settings: Settings {
            disable_recovery: true,
            compact: true,
            zoom: config::Zoom::new(125).expect("fixture zoom"),
            auto_refresh: AutoRefresh::Thirty,
            usage_range: TimeRange::Week,
            request_range: TimeRange::Month,
            request_result: RequestResult::Failed,
            request_search: String::new(),
            log_range: LogRange::Today,
            log_level: LogLevels::from_flags(true, false, true, false),
            log_keyword: String::new(),
            sidebar: SidebarMode::IconsOnly,
            reduced_motion: MotionPreference::Reduced,
            reduce_transparency: true,
            accent: AccentMode::System,
            export_dir: None,
            request_chart_collapsed: Some(true),
            ..Settings::default()
        },
    }
}

#[test]
fn export_is_allowlisted_and_round_trips_ordinary_settings() {
    let dir = TempDir::new("config-migration-roundtrip");
    let path = dir.path().join("exports").join("desktop-settings.json");
    let current = ordinary_config();

    let actual = um_desktop::config_migration::export_to(&path, &current).expect("export settings");
    assert_eq!(actual, path);
    let document: Value =
        serde_json::from_slice(&std::fs::read(&actual).expect("read export")).expect("json");

    assert_eq!(document["format"], um_desktop::config_migration::FORMAT);
    assert_eq!(document["version"], um_desktop::config_migration::VERSION);
    let settings = document["settings"].as_object().expect("settings object");
    for excluded in [
        "password",
        "account",
        "credentials",
        "token",
        "api_key",
        "browser_session",
        "capture_enabled",
        "content_capture_enabled",
        "launch_at_login",
        "request_search",
        "log_keyword",
        "export_dir",
        "intro_dismissed",
    ] {
        assert!(!settings.contains_key(excluded), "{excluded} 必须排除");
    }

    let preview = um_desktop::config_migration::preview_file(&actual, &DesktopConfig::default())
        .expect("preview export");
    assert_eq!(preview.candidate, current);
    assert!(!preview.changes.is_empty());
}

#[test]
fn local_only_values_are_preserved_and_exports_never_overwrite() {
    let dir = TempDir::new("config-migration-private");
    let requested = dir.path().join("desktop-settings.json");
    std::fs::write(&requested, "existing file").expect("seed existing export");
    let exported = DesktopConfig {
        intro_dismissed: true,
        tray_hint_seen: true,
        settings: Settings {
            request_search: "account@example.test".into(),
            log_keyword: "authorization=secret".into(),
            export_dir: Some(PathBuf::from("C:/Users/fixture-user/exports")),
            launch_at_login: true,
            ..ordinary_config().settings
        },
        ..ordinary_config()
    };
    let local = DesktopConfig {
        intro_dismissed: false,
        settings: Settings {
            request_search: "local-search".into(),
            log_keyword: "local-log".into(),
            export_dir: Some(PathBuf::from("D:/local-only")),
            launch_at_login: false,
            ..DesktopConfig::default().settings
        },
        ..DesktopConfig::default()
    };

    let actual = um_desktop::config_migration::export_to(&requested, &exported)
        .expect("write a unique export");
    assert_ne!(actual, requested);
    assert_eq!(
        std::fs::read_to_string(&requested).expect("existing file"),
        "existing file"
    );

    let document: Value =
        serde_json::from_slice(&std::fs::read(&actual).expect("read export")).expect("json");
    let settings = document["settings"].as_object().expect("settings");
    for local_only in LOCAL_ONLY {
        assert!(!settings.contains_key(*local_only), "{local_only} 不得导出");
    }
    assert!(document.get("intro_dismissed").is_none());
    assert!(document.get("tray_hint_seen").is_none());

    let preview = um_desktop::config_migration::preview_file(&actual, &local)
        .expect("preview private export");
    assert_eq!(preview.candidate.intro_dismissed, local.intro_dismissed);
    assert_eq!(preview.candidate.tray_hint_seen, local.tray_hint_seen);
    assert_eq!(
        preview.candidate.settings.request_search,
        local.settings.request_search
    );
    assert_eq!(
        preview.candidate.settings.log_keyword,
        local.settings.log_keyword
    );
    assert_eq!(
        preview.candidate.settings.export_dir,
        local.settings.export_dir
    );
    assert_eq!(
        preview.candidate.settings.launch_at_login,
        local.settings.launch_at_login
    );
    assert!(
        preview
            .changes
            .iter()
            .all(|change| !["请求搜索", "日志关键词", "导出目录", "首次引导"]
                .iter()
                .any(|label| change.field.contains(label))),
        "{:?}",
        preview.changes
    );
}

#[test]
fn malformed_or_out_of_range_imports_are_rejected_before_apply() {
    let current = DesktopConfig::default();
    for document in [
        "{not json",
        r#"{"format":"chat2api.desktop-settings","version":99,"settings":{}}"#,
        r#"{"format":"chat2api.desktop-settings","version":1,"settings":{"model_api_port":0}}"#,
        r#"{"format":"chat2api.desktop-settings","version":1,"settings":{"model_api_port":8000}}"#,
        r#"{"format":"chat2api.desktop-settings","version":1,"settings":{"theme":"sepia"}}"#,
        r#"{"format":"chat2api.desktop-settings","version":1,"settings":{"zoom_percent":101}}"#,
        r#"{"format":"chat2api.desktop-settings","version":1,"settings":{"gateway_limits":{"concurrency":999,"queue":0,"first":60,"silence":60,"total":600}}}"#,
        r#"{"format":"chat2api.desktop-settings","version":1,"settings":{"capture_enabled":true}}"#,
    ] {
        assert!(
            um_desktop::config_migration::preview_text(document, &current).is_err(),
            "{document}"
        );
    }
}

#[test]
fn preview_file_rejects_an_oversized_document_before_parsing() {
    let dir = TempDir::new("config-migration-large");
    let path = dir.path().join("large.json");
    let size = um_desktop::config_migration::MAX_IMPORT_BYTES + 1;
    let file = std::fs::File::create(&path).expect("create large import");
    file.set_len(size).expect("size large import");
    let error = um_desktop::config_migration::preview_file(&path, &DesktopConfig::default())
        .expect_err("oversized import");
    assert!(error.contains("超过"), "{error}");
}

#[test]
fn closed_set_preview_values_are_visible_in_chinese() {
    let text = um_desktop::config_migration::export_json(&ordinary_config()).expect("export");
    let preview = um_desktop::config_migration::preview_text(&text, &DesktopConfig::default())
        .expect("preview");
    let imported = |field: &str| {
        preview
            .changes
            .iter()
            .find(|change| change.field == field)
            .unwrap_or_else(|| panic!("missing {field}"))
            .imported
            .as_str()
    };
    assert_eq!(imported("控制台主题"), "深色");
    assert_eq!(imported("信息密度"), "紧凑");
    assert_eq!(imported("侧栏默认"), "仅图标");
    assert_eq!(imported("减少动画"), "减少动画");
    assert_eq!(imported("强调色"), "跟随 Windows");
    assert_eq!(imported("自动刷新"), "30 秒");
    assert_eq!(imported("用量范围"), "7 天");
    assert_eq!(imported("请求范围"), "30 天");
    assert_eq!(imported("请求结果"), "失败");
    assert_eq!(imported("日志范围"), "今天");
    assert_eq!(imported("日志级别"), "错误、信息");
    assert_eq!(imported("异常退出后恢复"), "关闭");
}

#[test]
fn apply_switches_port_before_saving_and_restores_the_previous_config_on_failure() {
    let current = DesktopConfig {
        model_api_port: 7999,
        ..DesktopConfig::default()
    };
    let text = um_desktop::config_migration::export_json(&ordinary_config()).expect("export");
    let preview = um_desktop::config_migration::preview_text(&text, &current).expect("preview");

    let mut saves = Vec::new();
    let mut switches = Vec::new();
    let applied = um_desktop::config_migration::apply(
        &preview,
        &current,
        |config| {
            saves.push(config.clone());
            Ok(())
        },
        |from, to| {
            switches.push((from, to));
            Ok(())
        },
    )
    .expect("apply migration");
    assert_eq!(switches, vec![(7999, 8123)]);
    assert_eq!(saves, vec![preview.candidate.clone()]);
    assert_eq!(applied.previous, current);
    assert_eq!(applied.current, preview.candidate);

    let mut saves = Vec::new();
    let mut switches = Vec::new();
    let failure = um_desktop::config_migration::apply(
        &preview,
        &current,
        |config| {
            saves.push(config.clone());
            if saves.len() == 1 {
                Err("synthetic save failure".into())
            } else {
                Ok(())
            }
        },
        |from, to| {
            switches.push((from, to));
            Ok(())
        },
    )
    .expect_err("candidate save must fail");
    assert!(failure.message.contains("synthetic save failure"));
    assert!(failure.rollback_errors.is_empty());
    assert_eq!(switches, vec![(7999, 8123), (8123, 7999)]);
    assert_eq!(saves, vec![preview.candidate.clone(), current.clone()]);
}

#[test]
fn explicit_rollback_restores_the_previous_port_and_configuration() {
    let current = DesktopConfig {
        model_api_port: 7999,
        ..DesktopConfig::default()
    };
    let text = um_desktop::config_migration::export_json(&ordinary_config()).expect("export");
    let preview = um_desktop::config_migration::preview_text(&text, &current).expect("preview");
    let applied =
        um_desktop::config_migration::apply(&preview, &current, |_| Ok(()), |_, _| Ok(()))
            .expect("apply migration");

    let mut saves = Vec::new();
    let mut switches = Vec::new();
    let restored = um_desktop::config_migration::rollback(
        &applied,
        &applied.current,
        |config| {
            saves.push(config.clone());
            Ok(())
        },
        |from, to| {
            switches.push((from, to));
            Ok(())
        },
    )
    .expect("rollback migration");
    assert_eq!(switches, vec![(8123, 7999)]);
    assert_eq!(saves, vec![current.clone()]);
    assert_eq!(restored, current);
}

#[test]
fn a_stale_preview_or_failed_port_switch_has_no_candidate_side_effect() {
    let current = DesktopConfig {
        model_api_port: 7999,
        ..DesktopConfig::default()
    };
    let text = um_desktop::config_migration::export_json(&ordinary_config()).expect("export");
    let preview = um_desktop::config_migration::preview_text(&text, &current).expect("preview");
    let changed = DesktopConfig {
        theme: ThemeMode::Light,
        ..current.clone()
    };
    let calls = Cell::new(0);
    let stale = um_desktop::config_migration::apply(
        &preview,
        &changed,
        |_| {
            calls.set(calls.get() + 1);
            Ok(())
        },
        |_, _| {
            calls.set(calls.get() + 1);
            Ok(())
        },
    )
    .expect_err("stale preview");
    assert!(stale.message.contains("过期"));
    assert_eq!(calls.get(), 0);

    let mut saves = Vec::new();
    let mut switches = Vec::new();
    let rejected = um_desktop::config_migration::apply(
        &preview,
        &current,
        |config| {
            saves.push(config.clone());
            Ok(())
        },
        |from, to| {
            switches.push((from, to));
            Err("synthetic port conflict".into())
        },
    )
    .expect_err("port rejection");
    assert!(rejected.message.contains("synthetic port conflict"));
    assert_eq!(switches, vec![(7999, 8123)]);
    assert_eq!(saves, vec![current]);
}

#[test]
fn all_retention_fields_round_trip_and_a_partial_update_keeps_other_choices() {
    use um_desktop::config_migration::{export_json, preview_text, FORMAT, VERSION};
    use um_desktop::retention::RetentionConfig;
    let current = DesktopConfig {
        retention: RetentionConfig {
            usage_ledger_days: Some(3650),
            request_metadata_days: Some(20),
            model_test_history_days: Some(1),
            runtime_log_days: None,
            login_round_days: Some(7),
            content_capture_hours: 720,
        },
        ..Default::default()
    };
    let text = export_json(&current).unwrap();
    let preview = preview_text(&text, &DesktopConfig::default()).unwrap();
    assert_eq!(preview.candidate, current);
    assert_eq!(preview.changes.len(), 6);
    assert!(preview
        .changes
        .iter()
        .any(|c| c.field.contains("临时正文") && c.imported == "720 小时"));
    assert!(preview
        .changes
        .iter()
        .any(|c| c.field.contains("运行日志") && c.imported == "长期"));
    let doc = serde_json::json!({
        "format": FORMAT, "version": VERSION,
        "settings":{"retention":{"usage_ledger_days":null, "content_capture_hours":1}}
    });
    let partial = preview_text(&doc.to_string(), &current).unwrap();
    let mut expected = current.clone();
    expected.retention.usage_ledger_days = None;
    expected.retention.content_capture_hours = 1;
    assert_eq!(partial.candidate, expected);
    assert_eq!(partial.changes.len(), 2);
}

#[test]
fn rejects_invalid_retention_and_never_echoes_untrusted_fields_or_values() {
    use serde_json::json;
    use um_desktop::config_migration::{preview_text, FORMAT, VERSION};
    for settings in [
        json!({"retention":null}),
        json!({"retention":{"runtime_log_days":"30"}}),
        json!({"retention":{"request_metadata_days":0}}),
        json!({"retention":{"usage_ledger_days":3651}}),
        json!({"retention":{"login_round_days":-1}}),
        json!({"retention":{"content_capture_hours":null}}),
        json!({"retention":{"content_capture_hours":721}}),
        json!({"retention":{"content_capture_hours":false}}),
        json!({"retention":{"capture_enabled":true}}),
        json!({"fixture-private-data":true}),
        json!({"theme":"fixture-private-data"}),
        json!({"gateway_limits":{"queue":"fixture-private-data"}}),
        json!({"notifications":{"fixture-private-data":false}}),
    ] {
        let doc = json!({"format":FORMAT, "version":VERSION, "settings":settings});
        let error = preview_text(&doc.to_string(), &DesktopConfig::default()).unwrap_err();
        assert!(
            !error.contains("fixture-private-data"),
            "导入错误回显了原始字段或值"
        );
    }
}

#[test]
fn look_migration_exports_active_fields_and_preserves_local_legacy_values() {
    use um_desktop::config_migration::{export_json, preview_text};

    let exported = DesktopConfig {
        settings: Settings {
            look: Look {
                dark: DarkStyle::Black,
                material: Material::MicaAlt,
                tint: BackgroundTint::Color(0x123ABC),
                accent_rgb: Some(0xABCDEF),
                image: Some(PathBuf::from("C:/Users/fixture/exported-private.png")),
                image_opacity: 64,
            },
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    let local = DesktopConfig {
        settings: Settings {
            look: Look {
                image: Some(PathBuf::from("D:/local-private/background.png")),
                ..Look::default()
            },
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };

    let text = export_json(&exported).expect("export look");
    assert!(!text.contains("exported-private.png"), "{text}");
    assert!(!text.contains("private.png"), "{text}");
    let document: Value = serde_json::from_str(&text).expect("json");
    let look = document["settings"]["look"]
        .as_object()
        .expect("settings.look object");
    assert_eq!(look["dark"], "black");
    assert_eq!(look["material"], "mica_alt");
    assert!(!look.contains_key("tint"));
    assert_eq!(look["accent_rgb"], "#ABCDEF");
    assert!(!look.contains_key("image_opacity"));
    assert!(!look.contains_key("image"), "迁移导出不得包含本地图片路径");

    let preview = preview_text(&text, &local).expect("preview look");
    assert_eq!(preview.candidate.settings.look.dark, DarkStyle::Black);
    assert_eq!(preview.candidate.settings.look.material, Material::MicaAlt);
    assert_eq!(
        preview.candidate.settings.look.tint,
        local.settings.look.tint
    );
    assert_eq!(preview.candidate.settings.look.accent_rgb, Some(0xABCDEF));
    assert_eq!(
        preview.candidate.settings.look.image,
        local.settings.look.image
    );
    assert_eq!(
        preview.candidate.settings.look.image_opacity,
        local.settings.look.image_opacity
    );
    assert!(!preview
        .changes
        .iter()
        .any(|change| matches!(change.field.as_str(), "背景色调" | "图片透明度")));
    for field in ["深色风格", "窗口材质", "强调色值"] {
        assert!(
            preview.changes.iter().any(|change| change.field == field),
            "缺少 {field} 差异：{:?}",
            preview.changes
        );
    }
}

#[test]
fn look_migration_rejects_invalid_and_path_fields_without_echoing_values() {
    use serde_json::json;
    use um_desktop::config_migration::{preview_text, FORMAT, VERSION};

    for settings in [
        json!({"look": {"image": "fixture-private-data"}}),
        json!({"look": {"dark": "fixture-private-data"}}),
        json!({"look": {"material": "fixture-private-data"}}),
        json!({"look": {"tint": "fixture-private-data"}}),
        json!({"look": {"tint": "#12345"}}),
        json!({"look": {"accent_rgb": "fixture-private-data"}}),
        json!({"look": {"accent_rgb": 123}}),
        json!({"look": {"image_opacity": 101}}),
        json!({"look": {"image_opacity": "fixture-private-data"}}),
        json!({"look": {"fixture-private-data": true}}),
        json!({"look": []}),
        json!({"look": "fixture-private-data"}),
    ] {
        let document = json!({"format": FORMAT, "version": VERSION, "settings": settings});
        let error = preview_text(&document.to_string(), &DesktopConfig::default()).unwrap_err();
        assert!(
            !error.contains("fixture-private-data"),
            "导入错误回显了原始字段或值：{error}"
        );
    }
}

#[test]
fn partial_look_import_keeps_local_image_and_rollback_restores_original_look() {
    use um_desktop::config_migration::{apply, export_json, preview_text, rollback};

    let original = DesktopConfig {
        settings: Settings {
            look: Look {
                dark: DarkStyle::Gray,
                material: Material::Mica,
                tint: BackgroundTint::Paper,
                accent_rgb: Some(0x445566),
                image: Some(PathBuf::from("C:/Users/fixture/private-original.png")),
                image_opacity: 27,
            },
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    let document = serde_json::json!({
        "format": um_desktop::config_migration::FORMAT,
        "version": um_desktop::config_migration::VERSION,
        "settings": {
            "look": {
                "dark": "black",
                "material": "solid",
                "tint": "#123456",
                "accent_rgb": null,
                "image_opacity": 80
            }
        }
    });
    let preview = preview_text(&document.to_string(), &original).expect("preview partial look");
    assert_eq!(preview.candidate.settings.look.dark, DarkStyle::Black);
    assert_eq!(preview.candidate.settings.look.material, Material::Solid);
    assert_eq!(
        preview.candidate.settings.look.tint,
        original.settings.look.tint
    );
    assert_eq!(preview.candidate.settings.look.accent_rgb, None);
    assert_eq!(
        preview.candidate.settings.look.image,
        original.settings.look.image
    );
    assert_eq!(
        preview.candidate.settings.look.image_opacity,
        original.settings.look.image_opacity
    );

    let exported = DesktopConfig {
        settings: Settings {
            look: Look {
                dark: DarkStyle::Black,
                material: Material::Acrylic,
                tint: BackgroundTint::White,
                accent_rgb: Some(0xABCDEF),
                image: Some(PathBuf::from("C:/Users/fixture/private-exported.png")),
                image_opacity: 64,
            },
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    let text = export_json(&exported).expect("export look");
    let full_preview = preview_text(&text, &original).expect("preview full look");
    assert_eq!(
        full_preview.candidate.settings.look.image,
        original.settings.look.image
    );

    let applied = apply(
        &full_preview,
        &original,
        |_| Ok(()),
        |_, _| panic!("端口未变化"),
    )
    .expect("apply look");
    assert_eq!(
        applied.current.settings.look.image,
        original.settings.look.image
    );
    let mut saved = Vec::new();
    let restored = rollback(
        &applied,
        &applied.current,
        |config| {
            saved.push(config.clone());
            Ok(())
        },
        |_, _| panic!("端口未变化"),
    )
    .expect("rollback look");
    assert_eq!(saved, vec![original.clone()]);
    assert_eq!(restored, original);
}
