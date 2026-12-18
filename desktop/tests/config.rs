use std::path::{Path, PathBuf};

use um_desktop::config::{
    apply_theme, config_dir, config_path, load_from, load_from_with_warnings, model_api_bind,
    parse_config, parse_config_with_warnings, prepare_data_location, resolve_data_location,
    save_to, validate_port, write_blocker, AccentMode, AutoRefresh, BackgroundTint, DarkStyle,
    DataRootMode, DesktopConfig, LoadOutcome, LogLevels, LogRange, Look, Material,
    MotionPreference, RequestResult, Settings, SidebarMode, ThemeMode, TimeRange,
    DEFAULT_MODEL_API_PORT, MODEL_API_HOST,
};

mod common;
use common::TempDir;

fn assert_default_settings(settings: &Settings) {
    assert_eq!(settings.auto_refresh, AutoRefresh::Five);
    assert_eq!(settings.auto_refresh.seconds(), 5);
    assert_eq!(settings.usage_range, TimeRange::Today);
    assert_eq!(settings.request_range, TimeRange::Today);
    assert_eq!(settings.request_result, RequestResult::All);
    assert_eq!(settings.request_search, "");
    assert_eq!(settings.log_range, LogRange::Live);
    assert_eq!(settings.log_level, LogLevels::default());
    assert!(settings.log_level.flags() == (false, false, false, false));
    assert_eq!(settings.log_keyword, "");
    assert_eq!(settings.sidebar, SidebarMode::Expanded);
    assert_eq!(settings.reduced_motion, MotionPreference::System);
    assert!(!settings.reduce_transparency);
    assert_eq!(settings.accent, AccentMode::Unified);
    assert_eq!(settings.look, Look::default());
    assert_eq!(settings.look.dark, DarkStyle::Gray);
    assert_eq!(settings.look.material, Material::Mica);
    assert_eq!(settings.look.tint, BackgroundTint::Default);
    assert_eq!(settings.look.accent_rgb, None);
    assert_eq!(settings.look.image, None);
    assert_eq!(settings.look.image_opacity, 18);
    assert!(!settings.launch_at_login);
    assert_eq!(settings.export_dir, None);
    assert_eq!(settings.request_chart_collapsed, None);
}

fn non_default_settings() -> Settings {
    Settings {
        compact: true,
        zoom: um_desktop::config::Zoom::new(125).unwrap(),
        auto_refresh: AutoRefresh::Fifteen,
        usage_range: TimeRange::Month,
        request_range: TimeRange::Week,
        request_result: RequestResult::Failed,
        request_search: "fixture".to_string(),
        log_range: LogRange::Month,
        log_level: LogLevels::from_flags(false, true, false, false),
        log_keyword: "timeout".to_string(),
        sidebar: SidebarMode::IconsOnly,
        reduced_motion: MotionPreference::Reduced,
        reduce_transparency: true,
        accent: AccentMode::System,
        look: Look {
            dark: DarkStyle::Black,
            material: Material::Acrylic,
            tint: BackgroundTint::Color(0x0A1B2C),
            accent_rgb: Some(0xABCDEF),
            image: Some(PathBuf::from("D:/fixture/background.png")),
            image_opacity: 64,
        },
        notifications: Default::default(),
        gateway_limits: Default::default(),
        disable_recovery: false,
        launch_at_login: true,
        export_dir: Some(PathBuf::from("D:/exports")),
        request_chart_collapsed: Some(true),
    }
}

#[test]
fn default_model_api_port_is_7999_on_loopback() {
    let config = DesktopConfig::default();
    assert_eq!(config.model_api_port, DEFAULT_MODEL_API_PORT);
    assert_eq!(config.model_api_port, 7999);
    assert_eq!(MODEL_API_HOST, "127.0.0.1");
    assert_eq!(model_api_bind(&config), "127.0.0.1:7999");
}

#[test]
fn config_path_lives_under_um2api_local_app_data() {
    let root = Path::new("AppData/Local");
    assert_eq!(config_dir(root), root.join("UM2API"));
    assert_eq!(config_path(root), root.join("UM2API/desktop.json"));
}

#[test]
fn installed_data_location_uses_um2api_and_leaves_legacy_directory_untouched() {
    let dir = TempDir::new("config-installed-layout");
    let local = dir.path().join("LocalAppData");
    let legacy = local.join("Chat2API");
    std::fs::create_dir_all(&legacy).expect("create legacy directory");
    let legacy_config = legacy.join("desktop.json");
    let legacy_sentinel = br#"{"version":2,"model_api_port":7998}"#;
    std::fs::write(&legacy_config, legacy_sentinel).expect("seed legacy config");

    let exe = dir
        .path()
        .join("Program Files")
        .join("UM2API")
        .join("UM2API.exe");
    let location =
        prepare_data_location(&exe, Some(local.as_os_str())).expect("installed location");

    assert_eq!(location.mode, DataRootMode::Installed);
    assert_eq!(location.app_data_root, local.join("UM2API"));
    assert_eq!(
        location.config_path,
        local.join("UM2API").join("desktop.json")
    );
    assert!(location.app_data_root.is_dir());
    assert!(!location.config_path.exists());
    assert_eq!(load_from(&location.config_path), LoadOutcome::Missing);
    assert_eq!(
        std::fs::read(&legacy_config).expect("read legacy config"),
        legacy_sentinel
    );
    let entries: Vec<_> = std::fs::read_dir(&legacy)
        .expect("read legacy directory")
        .map(|entry| entry.expect("legacy entry").file_name())
        .collect();
    assert_eq!(entries, vec![std::ffi::OsString::from("desktop.json")]);
}

#[test]
fn legacy_chat2api_file_does_not_affect_um2api_location() {
    let dir = TempDir::new("config-legacy-blocker");
    let local = dir.path().join("LocalAppData");
    std::fs::create_dir_all(&local).expect("create local app data");
    let legacy = local.join("Chat2API");
    std::fs::write(&legacy, b"legacy sentinel").expect("write legacy blocker");
    let exe = dir.path().join("app").join("UM2API.exe");

    let location = prepare_data_location(&exe, Some(local.as_os_str())).expect("UM2API location");

    assert_eq!(location.app_data_root, local.join("UM2API"));
    assert!(location.app_data_root.is_dir());
    assert_eq!(
        std::fs::read(&legacy).expect("read legacy blocker"),
        b"legacy sentinel"
    );
}

#[test]
fn portable_flag_uses_exe_sibling_data_without_local_app_data() {
    let dir = TempDir::new("config-portable-layout");
    let exe_dir = dir.path().join("UM2API-Windows-x64");
    std::fs::create_dir_all(&exe_dir).expect("create portable directory");
    let flag = exe_dir.join("portable.flag");
    std::fs::write(&flag, b"").expect("write portable flag");
    let exe = exe_dir.join("UM2API.exe");

    let resolved =
        resolve_data_location(&exe, Some(Path::new("relative/LocalAppData").as_os_str()))
            .expect("portable ignores LOCALAPPDATA");
    assert_eq!(resolved.mode, DataRootMode::Portable);
    assert_eq!(resolved.app_data_root, exe_dir.join("data"));
    assert_eq!(
        resolved.config_path,
        exe_dir.join("data").join("desktop.json")
    );
    assert!(!resolved.app_data_root.exists());

    let location = prepare_data_location(&exe, None).expect("prepare portable location");
    assert_eq!(location, resolved);
    assert!(location.app_data_root.is_dir());
}

#[test]
fn installed_location_rejects_missing_or_relative_local_app_data() {
    let dir = TempDir::new("config-invalid-local");
    let exe_dir = dir.path().join("app");
    std::fs::create_dir_all(&exe_dir).expect("create app directory");
    let exe = exe_dir.join("UM2API.exe");

    let missing = prepare_data_location(&exe, None).expect_err("missing LOCALAPPDATA");
    assert!(missing.contains("LOCALAPPDATA"), "{missing}");
    assert!(!exe_dir.join("data").exists());

    let relative =
        resolve_data_location(&exe, Some(Path::new("relative/LocalAppData").as_os_str()))
            .expect_err("relative LOCALAPPDATA");
    assert!(relative.contains("LOCALAPPDATA"), "{relative}");
    assert!(!exe_dir.join("data").exists());
}

#[test]
fn relative_exe_path_is_rejected_instead_of_using_cwd() {
    let error = resolve_data_location(Path::new("UM2API.exe"), None)
        .expect_err("relative executable path must not use cwd");
    assert!(
        error.contains("当前程序") || error.contains("绝对路径"),
        "{error}"
    );
}

#[test]
fn portable_flag_must_be_a_regular_file() {
    let dir = TempDir::new("config-portable-directory");
    let exe_dir = dir.path().join("app");
    let flag = exe_dir.join("portable.flag");
    std::fs::create_dir_all(&flag).expect("create directory marker");
    let exe = exe_dir.join("UM2API.exe");

    let error = prepare_data_location(&exe, None).expect_err("directory marker");
    assert!(error.contains("portable.flag"), "{error}");
    assert!(!exe_dir.join("data").exists());
}

#[cfg(windows)]
#[test]
fn a_linked_data_root_never_reuses_another_instances_data() {
    let dir = TempDir::new("config-data-link");
    let legacy = dir.path().join("Chat2API");
    std::fs::create_dir(&legacy).unwrap();
    std::fs::write(legacy.join("desktop.json"), b"old").unwrap();
    let exe = dir.path().join("UM2API.exe");
    for name in ["UM2API", "data"] {
        if name == "data" {
            std::fs::write(dir.path().join("portable.flag"), b"").unwrap();
        }
        if let Err(error) = std::os::windows::fs::symlink_dir(&legacy, dir.path().join(name)) {
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                return;
            }
            panic!("create directory link: {error}");
        }
        let result = prepare_data_location(&exe, Some(dir.path().as_os_str()));
        assert!(result.is_err(), "数据根不能跳转到另一份用户数据");
        assert_eq!(std::fs::read(legacy.join("desktop.json")).unwrap(), b"old");
    }
}

#[cfg(windows)]
#[test]
fn portable_flag_symlink_is_rejected() {
    let dir = TempDir::new("config-portable-symlink");
    let exe_dir = dir.path().join("app");
    std::fs::create_dir_all(&exe_dir).expect("create app directory");
    let target = dir.path().join("real-flag");
    std::fs::write(&target, b"").expect("write symlink target");
    let flag = exe_dir.join("portable.flag");
    if let Err(error) = std::os::windows::fs::symlink_file(&target, &flag) {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            return;
        }
        panic!("create symlink fixture: {error}");
    }
    let exe = exe_dir.join("UM2API.exe");

    let error = prepare_data_location(&exe, None).expect_err("symlink marker");
    assert!(error.contains("portable.flag"), "{error}");
    assert!(!exe_dir.join("data").exists());
}

#[test]
fn data_root_creation_failure_is_reported_without_touching_legacy_data() {
    let dir = TempDir::new("config-root-blocked");
    let local = dir.path().join("LocalAppData");
    let legacy = local.join("Chat2API");
    std::fs::create_dir_all(&legacy).expect("create legacy directory");
    let legacy_file = legacy.join("desktop.json");
    std::fs::write(&legacy_file, b"legacy sentinel").expect("write legacy sentinel");
    let blocked_root = local.join("UM2API");
    std::fs::write(&blocked_root, b"not a directory").expect("write root blocker");
    let exe = dir.path().join("app").join("UM2API.exe");

    let error =
        prepare_data_location(&exe, Some(local.as_os_str())).expect_err("data root file must fail");
    assert!(error.contains("数据目录"), "{error}");
    assert_eq!(
        std::fs::read(&blocked_root).expect("read root blocker"),
        b"not a directory"
    );
    assert_eq!(
        std::fs::read(&legacy_file).expect("read legacy sentinel"),
        b"legacy sentinel"
    );

    let portable_dir = dir.path().join("portable");
    std::fs::create_dir_all(&portable_dir).expect("create portable app");
    std::fs::write(portable_dir.join("portable.flag"), b"").expect("write portable flag");
    let portable_root = portable_dir.join("data");
    std::fs::write(&portable_root, b"not a directory").expect("write portable root blocker");
    let portable_exe = portable_dir.join("UM2API.exe");
    let error =
        prepare_data_location(&portable_exe, None).expect_err("portable data root file must fail");
    assert!(error.contains("数据目录"), "{error}");
    assert_eq!(
        std::fs::read(&portable_root).expect("read portable root blocker"),
        b"not a directory"
    );
}

#[test]
fn missing_file_is_a_legal_first_open_default() {
    let dir = TempDir::new("config-missing");
    let outcome = load_from(&dir.path().join("UM2API").join("desktop.json"));
    assert_eq!(outcome, LoadOutcome::Missing);
}

#[test]
fn save_then_load_round_trips_the_port() {
    let dir = TempDir::new("config-roundtrip");
    let path = dir.path().join("UM2API").join("desktop.json");
    save_to(
        &path,
        &DesktopConfig {
            model_api_port: 7998,
            ..DesktopConfig::default()
        },
    )
    .expect("save config");
    assert_eq!(
        load_from(&path),
        LoadOutcome::Loaded(DesktopConfig {
            model_api_port: 7998,
            ..DesktopConfig::default()
        })
    );
}

#[test]
fn saving_again_replaces_the_previous_port() {
    let dir = TempDir::new("config-overwrite");
    let path = dir.path().join("UM2API").join("desktop.json");
    save_to(
        &path,
        &DesktopConfig {
            model_api_port: 7999,
            ..DesktopConfig::default()
        },
    )
    .expect("first save");
    save_to(
        &path,
        &DesktopConfig {
            model_api_port: 7998,
            ..DesktopConfig::default()
        },
    )
    .expect("second save");
    assert_eq!(
        load_from(&path),
        LoadOutcome::Loaded(DesktopConfig {
            model_api_port: 7998,
            ..DesktopConfig::default()
        })
    );
}

#[test]
fn missing_theme_is_a_system_theme_from_older_configs() {
    let config = parse_config(r#"{"version":1,"model_api_port":7999}"#).expect("old config");
    assert_eq!(config.theme, ThemeMode::System);
}

#[test]
fn invalid_theme_values_fall_back_to_system() {
    for text in [
        r#"{"version":1,"model_api_port":7999,"theme":"sepia"}"#,
        r#"{"version":1,"model_api_port":7999,"theme":3}"#,
        r#"{"version":1,"model_api_port":7999,"theme":null}"#,
    ] {
        let config = parse_config(text).expect("theme is optional");
        assert_eq!(config.theme, ThemeMode::System, "{text}");
    }
}

#[test]
fn save_then_load_round_trips_the_theme() {
    let dir = TempDir::new("config-theme-roundtrip");
    let path = dir.path().join("UM2API").join("desktop.json");
    save_to(
        &path,
        &DesktopConfig {
            theme: ThemeMode::Dark,
            ..DesktopConfig::default()
        },
    )
    .expect("save theme");
    let text = std::fs::read_to_string(&path).expect("read config");
    assert!(text.contains(r#""theme": "dark""#), "{text}");
    assert_eq!(
        load_from(&path),
        LoadOutcome::Loaded(DesktopConfig {
            theme: ThemeMode::Dark,
            ..DesktopConfig::default()
        })
    );
}

#[test]
fn applying_a_theme_persists_it() {
    let dir = TempDir::new("config-theme-apply");
    let path = dir.path().join("UM2API").join("desktop.json");
    let mut config = DesktopConfig::default();
    apply_theme(Some(&path), &mut config, ThemeMode::Light).expect("save theme");
    assert_eq!(config.theme, ThemeMode::Light);
    assert_eq!(
        load_from(&path),
        LoadOutcome::Loaded(DesktopConfig {
            theme: ThemeMode::Light,
            ..DesktopConfig::default()
        })
    );
}

#[test]
fn failed_theme_save_keeps_the_new_mode_in_memory() {
    let dir = TempDir::new("config-theme-save-fail");
    let blocker = dir.path().join("blocked");
    std::fs::write(&blocker, "not a directory").expect("write blocker");
    let path = blocker.join("desktop.json");
    let mut config = DesktopConfig::default();
    let error = apply_theme(Some(&path), &mut config, ThemeMode::Dark).expect_err("save must fail");
    assert!(error.contains("主题已切换，但保存失败"), "{error}");
    assert_eq!(config.theme, ThemeMode::Dark);
    assert!(!path.exists());
}

#[test]
fn corrupt_json_is_reported_not_treated_as_default() {
    let dir = TempDir::new("config-corrupt");
    let path = dir.path().join("UM2API").join("desktop.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{not json").unwrap();
    match load_from(&path) {
        LoadOutcome::Invalid(reason) => assert!(reason.contains("JSON"), "{reason}"),
        other => panic!("corrupt config must be invalid, got {other:?}"),
    }
}

#[test]
fn missing_port_is_reported() {
    let error = parse_config(r#"{"version":1}"#).expect_err("missing port");
    assert!(error.contains("model_api_port"), "{error}");
}

#[test]
fn port_zero_and_out_of_range_are_rejected() {
    assert!(validate_port("0").is_err());
    assert!(validate_port("65536").is_err());
    assert!(validate_port("not-a-port").is_err());
    assert_eq!(validate_port(" 7999 ").unwrap(), 7999);
    assert_eq!(validate_port("7998").unwrap(), 7998);
    assert!(parse_config(r#"{"version":1,"model_api_port":0}"#).is_err());
    assert!(parse_config(r#"{"version":1,"model_api_port":70000}"#).is_err());
}

#[test]
fn save_rejects_port_zero_without_writing() {
    let dir = TempDir::new("config-zero");
    let path = dir.path().join("UM2API").join("desktop.json");
    let error = save_to(
        &path,
        &DesktopConfig {
            model_api_port: 0,
            ..DesktopConfig::default()
        },
    )
    .expect_err("port zero");
    assert!(error.contains("1-65535"), "{error}");
    assert!(!path.exists());
}

#[test]
fn defaults_cover_every_persisted_setting() {
    let config = DesktopConfig::default();
    assert_eq!(config.model_api_port, DEFAULT_MODEL_API_PORT);
    assert_eq!(config.theme, ThemeMode::System);
    assert!(!config.intro_dismissed);
    assert_default_settings(&config.settings);
}

#[test]
fn saving_writes_every_setting_to_desktop_json() {
    let dir = TempDir::new("config-settings-save");
    let path = dir.path().join("UM2API").join("desktop.json");
    let config = DesktopConfig {
        settings: non_default_settings(),
        ..DesktopConfig::default()
    };
    save_to(&path, &config).expect("save settings");
    let text = std::fs::read_to_string(&path).expect("read config");
    let body: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    assert_eq!(body["auto_refresh"], 15, "{text}");
    assert_eq!(body["usage_range"], "30d", "{text}");
    assert_eq!(body["request_range"], "7d", "{text}");
    assert_eq!(body["request_result"], "failed", "{text}");
    assert_eq!(body["request_search"], "fixture", "{text}");
    assert_eq!(body["log_range"], "30d", "{text}");
    assert_eq!(body["log_level"], serde_json::json!(["warn"]), "{text}");
    assert_eq!(body["log_keyword"], "timeout", "{text}");
    assert_eq!(body["sidebar"], "icons", "{text}");
    assert_eq!(body["reduced_motion"], "reduced", "{text}");
    assert_eq!(body["reduce_transparency"], true, "{text}");
    assert_eq!(body["accent"], "system", "{text}");
    assert_eq!(body["look"]["dark"], "black", "{text}");
    assert_eq!(body["look"]["material"], "acrylic", "{text}");
    assert_eq!(body["look"]["tint"], "#0A1B2C", "{text}");
    assert_eq!(body["look"]["accent_rgb"], "#ABCDEF", "{text}");
    assert_eq!(body["look"]["image"], "D:/fixture/background.png", "{text}");
    assert_eq!(body["look"]["image_opacity"], 64, "{text}");
    assert_eq!(body["launch_at_login"], true, "{text}");
    assert_eq!(body["export_dir"], "D:/exports", "{text}");
    assert_eq!(body["request_chart_collapsed"], true, "{text}");
}

#[test]
fn older_config_without_settings_uses_defaults_without_warnings() {
    let (config, warnings) =
        parse_config_with_warnings(r#"{"version":1,"model_api_port":7999}"#).expect("old config");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_default_settings(&config.settings);
}

#[test]
fn log_level_accepts_the_legacy_single_value_and_the_multi_select_array() {
    let legacy = parse_config(r#"{"version":2,"model_api_port":7999,"log_level":"warn"}"#)
        .expect("legacy single level loads");
    assert_eq!(
        legacy.settings.log_level,
        LogLevels::from_flags(false, true, false, false)
    );

    let multi = parse_config(r#"{"version":2,"model_api_port":7999,"log_level":["error","info"]}"#)
        .expect("level array loads");
    assert_eq!(
        multi.settings.log_level,
        LogLevels::from_flags(true, false, true, false)
    );

    let (invalid, warnings) = parse_config_with_warnings(
        r#"{"version":2,"model_api_port":7999,"log_level":["error","trace"]}"#,
    )
    .expect("unknown level names are warnings");
    assert_eq!(invalid.settings.log_level, LogLevels::default());
    assert!(
        warnings.iter().any(|warning| warning.contains("log_level")),
        "{warnings:?}"
    );
}

#[test]
fn an_invalid_log_range_lists_every_accepted_value() {
    let (_, warnings) = parse_config_with_warnings(
        r#"{"version":2,"model_api_port":7999,"log_range":"yesterday"}"#,
    )
    .expect("invalid log range is a warning");
    let warning = warnings
        .iter()
        .find(|warning| warning.contains("log_range"))
        .expect("log_range warning");
    assert!(warning.contains("24h"), "{warning}");
    assert!(warning.contains("all"), "{warning}");
}

#[test]
fn invalid_setting_values_fall_back_with_reasons() {
    let (config, warnings) = parse_config_with_warnings(
        r#"{
            "version":1,
            "model_api_port":7999,
            "auto_refresh":7,
            "usage_range":"year",
            "request_range":"tomorrow",
            "request_result":"maybe",
            "request_search":42,
            "log_range":"yesterday",
            "log_level":"trace",
            "log_keyword":false,
            "sidebar":"hidden",
            "reduced_motion":"always",
            "reduce_transparency":"yes",
            "accent":"sepia",
            "launch_at_login":"yes",
            "export_dir":42,
            "request_chart_collapsed":"auto"
        }"#,
    )
    .expect("invalid settings are warnings, not load failures");
    assert_default_settings(&config.settings);
    for field in [
        "auto_refresh",
        "usage_range",
        "request_range",
        "request_result",
        "request_search",
        "log_range",
        "log_level",
        "log_keyword",
        "sidebar",
        "reduced_motion",
        "reduce_transparency",
        "accent",
        "launch_at_login",
        "export_dir",
        "request_chart_collapsed",
    ] {
        assert!(
            warnings.iter().any(|warning| warning.contains(field)),
            "{field} 非法时必须说明原因：{warnings:?}"
        );
    }
}

#[test]
fn save_then_load_keeps_every_setting() {
    let dir = TempDir::new("config-settings-roundtrip");
    let path = dir.path().join("UM2API").join("desktop.json");
    let settings = non_default_settings();
    save_to(
        &path,
        &DesktopConfig {
            settings: settings.clone(),
            ..DesktopConfig::default()
        },
    )
    .expect("save settings");
    let (outcome, warnings) = load_from_with_warnings(&path);
    assert!(warnings.is_empty(), "{warnings:?}");
    match outcome {
        LoadOutcome::Loaded(config) => assert_eq!(config.settings, settings),
        other => panic!("saved settings must load, got {other:?}"),
    }
}

#[test]
fn a_manual_request_chart_choice_round_trips_through_desktop_json() {
    let dir = TempDir::new("config-request-chart");
    let path = dir.path().join("UM2API").join("desktop.json");
    let mut config = DesktopConfig {
        settings: Settings {
            request_chart_collapsed: Some(false),
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    save_to(&path, &config).expect("save chart choice");
    let (outcome, warnings) = load_from_with_warnings(&path);
    assert!(warnings.is_empty(), "{warnings:?}");
    let saved = match outcome {
        LoadOutcome::Loaded(config) => config,
        other => panic!("saved settings must load, got {other:?}"),
    };
    assert_eq!(saved.settings.request_chart_collapsed, Some(false));
    assert_eq!(config.settings.request_chart_collapsed, Some(false));
}

#[test]
fn failed_setting_save_keeps_the_new_setting_in_memory_and_reports_reason() {
    let dir = TempDir::new("config-settings-save-fail");
    let blocker = dir.path().join("blocked");
    std::fs::write(&blocker, "not a directory").expect("write blocker");
    let path = blocker.join("desktop.json");
    let mut config = DesktopConfig {
        settings: Settings {
            auto_refresh: AutoRefresh::Off,
            usage_range: TimeRange::All,
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    let error = save_to(&path, &config).expect_err("save must fail");
    assert!(!error.is_empty(), "保存失败必须给出原因");
    assert_eq!(config.settings.auto_refresh, AutoRefresh::Off);
    assert_eq!(config.settings.usage_range, TimeRange::All);
    assert!(!path.exists());
}

#[test]
fn default_motion_preference_follows_the_system_setting() {
    let config = DesktopConfig::default();
    assert!(config.settings.reduced_motion.allows(true));
    assert!(!config.settings.reduced_motion.allows(false));
    let reduced = DesktopConfig {
        settings: Settings {
            reduced_motion: MotionPreference::Reduced,
            ..Settings::default()
        },
        ..DesktopConfig::default()
    };
    assert!(!reduced.settings.reduced_motion.allows(true));
}

#[test]
fn look_defaults_and_round_trips_through_desktop_json() {
    fn assert_copy<T: Copy>() {}
    assert_copy::<DarkStyle>();
    assert_copy::<Material>();
    assert_copy::<BackgroundTint>();

    let defaults = Look::default();
    assert_eq!(defaults.dark, DarkStyle::Gray);
    assert_eq!(defaults.material, Material::Mica);
    assert_eq!(defaults.tint, BackgroundTint::Default);
    assert_eq!(defaults.accent_rgb, None);
    assert_eq!(defaults.image, None);
    assert_eq!(defaults.image_opacity, 18);

    let dir = TempDir::new("config-look-roundtrip");
    let path = dir.path().join("UM2API").join("desktop.json");
    let look = Look {
        dark: DarkStyle::Black,
        material: Material::MicaAlt,
        tint: BackgroundTint::Color(0x123ABC),
        accent_rgb: Some(0xABCDEF),
        image: Some(PathBuf::from("C:/Users/fixture/missing-background.png")),
        image_opacity: 42,
    };
    save_to(
        &path,
        &DesktopConfig {
            settings: Settings {
                look: look.clone(),
                ..Settings::default()
            },
            ..DesktopConfig::default()
        },
    )
    .expect("save look");
    let text = std::fs::read_to_string(&path).expect("read config");
    let body: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    assert_eq!(body["look"]["dark"], "black", "{text}");
    assert_eq!(body["look"]["material"], "mica_alt", "{text}");
    assert_eq!(body["look"]["tint"], "#123ABC", "{text}");
    assert_eq!(body["look"]["accent_rgb"], "#ABCDEF", "{text}");
    assert_eq!(
        body["look"]["image"], "C:/Users/fixture/missing-background.png",
        "{text}"
    );
    assert_eq!(body["look"]["image_opacity"], 42, "{text}");

    let (outcome, warnings) = load_from_with_warnings(&path);
    assert!(warnings.is_empty(), "{warnings:?}");
    match outcome {
        LoadOutcome::Loaded(config) => assert_eq!(config.settings.look, look),
        other => panic!("saved look must load, got {other:?}"),
    }
}

#[test]
fn older_config_without_look_fields_keeps_existing_defaults_without_warnings() {
    let (config, warnings) =
        parse_config_with_warnings(r#"{"version":2,"model_api_port":7999,"theme":"dark"}"#)
            .expect("old config");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(config.theme, ThemeMode::Dark);
    assert_eq!(config.settings.look, Look::default());
}

#[test]
fn invalid_look_fields_warn_independently_without_discarding_valid_values() {
    let text = serde_json::json!({
        "version": 2,
        "model_api_port": 7999,
        "compact": true,
        "look": {
            "dark": "black",
            "material": "glass",
            "tint": "#0a1b2c",
            "accent_rgb": "#12345",
            "image": "https://example.invalid/background.png",
            "image_opacity": 101
        }
    })
    .to_string();
    let (config, warnings) =
        parse_config_with_warnings(&text).expect("invalid look fields are warnings");
    assert!(config.settings.compact);
    assert_eq!(config.settings.look.dark, DarkStyle::Black);
    assert_eq!(config.settings.look.material, Material::Mica);
    assert_eq!(config.settings.look.tint, BackgroundTint::Color(0x0A1B2C));
    assert_eq!(config.settings.look.accent_rgb, None);
    assert_eq!(config.settings.look.image, None);
    assert_eq!(config.settings.look.image_opacity, 18);
    for field in [
        "look.material",
        "look.accent_rgb",
        "look.image",
        "look.image_opacity",
    ] {
        assert!(
            warnings.iter().any(|warning| warning.contains(field)),
            "{field} 非法时必须说明原因：{warnings:?}"
        );
    }
}

#[test]
fn unknown_look_values_and_non_object_look_warn_without_affecting_other_settings() {
    for look in [
        serde_json::json!({
            "dark": "blue",
            "material": "glass",
            "tint": "glass",
            "image_opacity": -1
        }),
        serde_json::json!([]),
        serde_json::json!("mica"),
    ] {
        let text = serde_json::json!({
            "version": 2,
            "model_api_port": 7999,
            "compact": true,
            "look": look
        })
        .to_string();
        let (config, warnings) =
            parse_config_with_warnings(&text).expect("unknown look is a warning");
        assert!(config.settings.compact);
        assert_eq!(config.settings.look, Look::default());
        assert!(
            warnings.iter().any(|warning| warning.contains("look")),
            "{warnings:?}"
        );
    }
}

#[test]
fn look_accepts_every_closed_set_value_and_color_boundaries() {
    for (dark, expected) in [("gray", DarkStyle::Gray), ("black", DarkStyle::Black)] {
        let text = serde_json::json!({
            "version": 2, "model_api_port": 7999,
            "look": {"dark": dark}
        })
        .to_string();
        let config = parse_config(&text).expect("dark style");
        assert_eq!(config.settings.look.dark, expected);
    }
    for (material, expected) in [
        ("mica", Material::Mica),
        ("mica_alt", Material::MicaAlt),
        ("acrylic", Material::Acrylic),
        ("solid", Material::Solid),
    ] {
        let text = serde_json::json!({
            "version": 2, "model_api_port": 7999,
            "look": {"material": material}
        })
        .to_string();
        let config = parse_config(&text).expect("material");
        assert_eq!(config.settings.look.material, expected);
    }
    for (tint, expected) in [
        ("default", BackgroundTint::Default),
        ("accent", BackgroundTint::Accent),
        ("paper", BackgroundTint::Paper),
        ("white", BackgroundTint::White),
        ("#000000", BackgroundTint::Color(0x000000)),
        ("#ffffff", BackgroundTint::Color(0xFFFFFF)),
    ] {
        let text = serde_json::json!({
            "version": 2, "model_api_port": 7999,
            "look": {"tint": tint}
        })
        .to_string();
        let config = parse_config(&text).expect("tint");
        assert_eq!(config.settings.look.tint, expected);
    }
    let text = serde_json::json!({
        "version": 2, "model_api_port": 7999,
        "look": {
            "accent_rgb": "#FFFFFF",
            "image": null,
            "image_opacity": 100
        }
    })
    .to_string();
    let (config, warnings) = parse_config_with_warnings(&text).expect("look boundaries");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(config.settings.look.accent_rgb, Some(0xFFFFFF));
    assert_eq!(config.settings.look.image, None);
    assert_eq!(config.settings.look.image_opacity, 100);
}

#[test]
fn invalid_look_colors_and_opacity_warn_and_fall_back() {
    for (tint, field) in [
        ("#12345", "look.tint"),
        ("#1234567", "look.tint"),
        ("123456", "look.tint"),
        ("#GGGGGG", "look.tint"),
    ] {
        let text = serde_json::json!({
            "version": 2, "model_api_port": 7999,
            "look": {"tint": tint, "dark": "black"}
        })
        .to_string();
        let (config, warnings) = parse_config_with_warnings(&text).expect("bad tint");
        assert_eq!(config.settings.look.tint, BackgroundTint::Default);
        assert_eq!(config.settings.look.dark, DarkStyle::Black);
        assert!(
            warnings.iter().any(|warning| warning.contains(field)),
            "{warnings:?}"
        );
    }
    for (opacity, is_invalid) in [
        (serde_json::json!(0), false),
        (serde_json::json!(100), false),
        (serde_json::json!(101), true),
        (serde_json::json!(-1), true),
        (serde_json::json!(18.5), true),
        (serde_json::json!("18"), true),
    ] {
        let text = serde_json::json!({
            "version": 2, "model_api_port": 7999,
            "look": {"image_opacity": opacity}
        })
        .to_string();
        let (config, warnings) = parse_config_with_warnings(&text).expect("opacity boundary");
        if is_invalid {
            assert_eq!(config.settings.look.image_opacity, 18);
            assert!(warnings
                .iter()
                .any(|warning| warning.contains("look.image_opacity")));
        } else {
            assert!(warnings.is_empty(), "{warnings:?}");
        }
    }
}

#[test]
fn look_image_accepts_missing_local_absolute_paths_without_probing_files() {
    for path in [
        r"C:\Users\fixture\missing.png",
        "C:/Users/fixture/missing.png",
        "D:/Pictures/background.webp",
    ] {
        let text = serde_json::json!({
            "version": 2, "model_api_port": 7999,
            "look": {"image": path}
        })
        .to_string();
        let (config, warnings) =
            parse_config_with_warnings(&text).expect("local absolute image path");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.settings.look.image, Some(PathBuf::from(path)));
        assert!(!Path::new(path).exists(), "测试夹具不应实际探测图片");
    }
}

#[test]
fn look_image_rejects_urls_network_device_relative_and_nul_paths_with_warnings() {
    for path in [
        "",
        "background.png",
        "./background.png",
        r"C:background.png",
        r"\background.png",
        "https://example.invalid/background.png",
        "file:///C:/background.png",
        r"\\server\share\background.png",
        "//server/share/background.png",
        r"\\?\C:\background.png",
        r"\\.\PhysicalDrive0",
        r"\??\C:\background.png",
        "/dev/sda",
        "C:\\bad\u{0000}path.png",
    ] {
        let text = serde_json::json!({
            "version": 2, "model_api_port": 7999,
            "look": {"image": path, "dark": "black"}
        })
        .to_string();
        let (config, warnings) =
            parse_config_with_warnings(&text).expect("invalid image path is a warning");
        assert_eq!(config.settings.look.image, None, "{path}");
        assert_eq!(config.settings.look.dark, DarkStyle::Black, "{path}");
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("look.image")),
            "{path}: {warnings:?}"
        );
    }
}

#[test]
fn saving_invalid_look_values_is_rejected_without_writing() {
    let invalid_looks = [
        Look {
            tint: BackgroundTint::Color(0x1_000_000),
            ..Look::default()
        },
        Look {
            accent_rgb: Some(0x1_000_000),
            ..Look::default()
        },
        Look {
            image_opacity: 101,
            ..Look::default()
        },
        Look {
            image: Some(PathBuf::from("relative/background.png")),
            ..Look::default()
        },
        Look {
            image: Some(PathBuf::from("https://example.invalid/background.png")),
            ..Look::default()
        },
        Look {
            image: Some(PathBuf::from(r"\\server\share\background.png")),
            ..Look::default()
        },
        Look {
            image: Some(PathBuf::from(r"\\?\C:\background.png")),
            ..Look::default()
        },
        Look {
            image: Some(PathBuf::from(r"\\.\PhysicalDrive0")),
            ..Look::default()
        },
        Look {
            image: Some(PathBuf::from("C:\\bad\u{0000}path.png")),
            ..Look::default()
        },
    ];
    for (index, look) in invalid_looks.into_iter().enumerate() {
        let dir = TempDir::new(&format!("config-invalid-look-{index}"));
        let path = dir.path().join("UM2API").join("desktop.json");
        let error = save_to(
            &path,
            &DesktopConfig {
                settings: Settings {
                    look,
                    ..Settings::default()
                },
                ..DesktopConfig::default()
            },
        )
        .expect_err("invalid look must not be saved");
        assert!(error.contains("look"), "{error}");
        assert!(!path.exists(), "invalid look must not write");
    }
}

#[test]
fn clearing_look_accent_and_image_returns_to_default_without_keys() {
    let dir = TempDir::new("config-look-clear");
    let path = dir.path().join("UM2API").join("desktop.json");
    save_to(
        &path,
        &DesktopConfig {
            settings: Settings {
                look: Look {
                    accent_rgb: Some(0x112233),
                    image: Some(PathBuf::from("C:/Users/fixture/background.png")),
                    image_opacity: 0,
                    ..Look::default()
                },
                ..Settings::default()
            },
            ..DesktopConfig::default()
        },
    )
    .expect("save custom look");
    save_to(&path, &DesktopConfig::default()).expect("clear look");
    let text = std::fs::read_to_string(&path).expect("read config");
    let body: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    assert!(body["look"].get("accent_rgb").is_none(), "{text}");
    assert!(body["look"].get("image").is_none(), "{text}");
    assert_eq!(body["look"]["image_opacity"], 18, "{text}");
    let (outcome, warnings) = load_from_with_warnings(&path);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(outcome, LoadOutcome::Loaded(DesktopConfig::default()));
}

#[test]
fn damaged_look_warns_and_blocks_overwriting_the_original_file() {
    let dir = TempDir::new("config-damaged-look");
    let path = dir.path().join("UM2API").join("desktop.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = serde_json::json!({
        "version": 2,
        "model_api_port": 7999,
        "compact": true,
        "look": {"dark": "blue", "material": "solid"}
    })
    .to_string();
    std::fs::write(&path, &original).unwrap();

    let (outcome, warnings) = load_from_with_warnings(&path);
    assert!(warnings.iter().any(|warning| warning.contains("look.dark")));
    match outcome {
        LoadOutcome::Loaded(config) => {
            assert!(config.settings.compact);
            assert_eq!(config.settings.look.dark, DarkStyle::Gray);
            assert_eq!(config.settings.look.material, Material::Solid);
        }
        other => panic!("damaged look must still load valid values, got {other:?}"),
    }
    let blocker = write_blocker(&path).expect("invalid look must block overwrite");
    assert!(blocker.contains("look.dark"), "{blocker}");
    let error = save_to(&path, &DesktopConfig::default()).expect_err("must not overwrite");
    assert!(error.contains("未覆盖原文件"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn invalid_look_save_keeps_an_existing_valid_configuration() {
    let dir = TempDir::new("config-invalid-look-preserve");
    let path = dir.path().join("UM2API").join("desktop.json");
    save_to(&path, &DesktopConfig::default()).expect("seed valid config");
    let before = std::fs::read_to_string(&path).unwrap();
    let error = save_to(
        &path,
        &DesktopConfig {
            settings: Settings {
                look: Look {
                    tint: BackgroundTint::Color(0x1_000_000),
                    ..Look::default()
                },
                ..Settings::default()
            },
            ..DesktopConfig::default()
        },
    )
    .expect_err("invalid look must not overwrite");
    assert!(error.contains("look.tint"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[cfg(windows)]
mod windows_acl {
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of};
    use std::os::windows::ffi::OsStrExt;

    use um_desktop::config::{save_to, DesktopConfig};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
    use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        AclSizeInformation, EqualSid, GetAce, GetAclInformation, GetSecurityDescriptorDacl,
        GetTokenInformation, TokenUser, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use super::TempDir;

    fn current_user_sid() -> PSID {
        unsafe {
            let mut token = windows::Win32::Foundation::HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).expect("token");
            let mut size = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
            let mut buffer = vec![0u8; size as usize];
            GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast::<c_void>()),
                size,
                &mut size,
            )
            .expect("token user");
            let _ = windows::Win32::Foundation::CloseHandle(token);
            (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid
        }
    }

    fn read_dacl(path: &std::path::Path) -> (u32, bool) {
        unsafe {
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut dacl = std::ptr::null_mut();
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            let result = GetNamedSecurityInfoW(
                PCWSTR(wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut dacl),
                None,
                &mut descriptor,
            );
            assert_eq!(result, ERROR_SUCCESS);
            let mut present = windows::core::BOOL::default();
            let mut dacl_from_sd = std::ptr::null_mut();
            let mut defaulted = windows::core::BOOL::default();
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl_from_sd, &mut defaulted)
                .expect("descriptor dacl");
            assert!(present.as_bool());
            let mut info = ACL_SIZE_INFORMATION::default();
            GetAclInformation(
                dacl_from_sd,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
            .expect("acl info");
            let current = current_user_sid();
            let mut only_current_user = true;
            for index in 0..info.AceCount {
                let mut ace = std::ptr::null_mut();
                GetAce(dacl_from_sd, index, &mut ace).expect("ace");
                let sid = PSID((ace.cast::<u8>()).add(offset_of!(
                    windows::Win32::Security::ACCESS_ALLOWED_ACE,
                    SidStart
                )) as *mut c_void);
                only_current_user &= EqualSid(sid, current).is_ok();
            }
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
            (info.AceCount, only_current_user)
        }
    }

    #[test]
    fn saved_config_acl_is_restricted_to_current_user() {
        let dir = TempDir::new("config-acl");
        let path = dir.path().join("UM2API").join("desktop.json");
        save_to(
            &path,
            &DesktopConfig {
                model_api_port: 7999,
                ..DesktopConfig::default()
            },
        )
        .expect("save config");
        let (ace_count, only_current_user) = read_dacl(&path);
        assert_eq!(ace_count, 1, "saved config must carry one ACE");
        assert!(only_current_user, "the only ACE must be the current user");
    }
}
