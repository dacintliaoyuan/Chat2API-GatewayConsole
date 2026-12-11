//! Domain checks for the saved appearance settings (#148): theme, sidebar,
//! reduced motion and reduced transparency.

use um_desktop::config::{
    apply_motion, apply_reduce_transparency, apply_sidebar, load_from, parse_config_with_warnings,
    DesktopConfig, LoadOutcome, MotionPreference, SidebarMode,
};

mod common;
use common::TempDir;

#[test]
fn appearance_choices_persist_to_desktop_json() {
    let dir = TempDir::new("appearance-settings");
    let path = dir.path().join("Chat2API").join("desktop.json");
    let mut config = DesktopConfig::default();

    apply_sidebar(Some(&path), &mut config, SidebarMode::IconsOnly).expect("save sidebar");
    apply_motion(Some(&path), &mut config, MotionPreference::Reduced).expect("save motion");
    apply_reduce_transparency(Some(&path), &mut config, true).expect("save transparency");
    assert_eq!(config.settings.sidebar, SidebarMode::IconsOnly);
    assert_eq!(config.settings.reduced_motion, MotionPreference::Reduced);
    assert!(config.settings.reduce_transparency);

    match load_from(&path) {
        LoadOutcome::Loaded(loaded) => {
            assert_eq!(loaded.settings.sidebar, SidebarMode::IconsOnly);
            assert_eq!(loaded.settings.reduced_motion, MotionPreference::Reduced);
            assert!(loaded.settings.reduce_transparency);
        }
        other => panic!("保存后的外观设置必须能重新加载，实际 {other:?}"),
    }
}

#[test]
fn failed_appearance_save_keeps_the_choice_in_memory_and_reports_reason() {
    let dir = TempDir::new("appearance-settings-fail");
    let blocker = dir.path().join("blocked");
    std::fs::write(&blocker, "not a directory").expect("write blocker");
    let path = blocker.join("desktop.json");
    let mut config = DesktopConfig::default();

    let error = apply_sidebar(Some(&path), &mut config, SidebarMode::IconsOnly)
        .expect_err("save must fail");
    assert!(error.contains("保存失败"), "{error}");
    assert_eq!(
        config.settings.sidebar,
        SidebarMode::IconsOnly,
        "保存失败时内存中的选择必须保留"
    );
}

#[test]
fn older_config_keeps_default_appearance_and_invalid_values_fall_back() {
    let (older, warnings) = parse_config_with_warnings(r#"{"version":1,"model_api_port":7999}"#)
        .expect("older config loads");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(older.settings.sidebar, SidebarMode::Expanded);
    assert_eq!(older.settings.reduced_motion, MotionPreference::System);
    assert!(!older.settings.reduce_transparency);

    let (invalid, warnings) = parse_config_with_warnings(
        r#"{
            "version":2,
            "model_api_port":7999,
            "sidebar":"hidden",
            "reduced_motion":"always",
            "reduce_transparency":"yes"
        }"#,
    )
    .expect("invalid appearance values are warnings");
    for field in ["sidebar", "reduced_motion", "reduce_transparency"] {
        assert!(
            warnings.iter().any(|warning| warning.contains(field)),
            "{field} 非法时必须说明原因：{warnings:?}"
        );
    }
    assert_eq!(invalid.settings.sidebar, SidebarMode::Expanded);
    assert_eq!(invalid.settings.reduced_motion, MotionPreference::System);
    assert!(!invalid.settings.reduce_transparency);
}
