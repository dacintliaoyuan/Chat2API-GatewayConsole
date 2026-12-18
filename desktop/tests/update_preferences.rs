use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use um_desktop::config::update::{
    decide_check, load_for_config, preferences_path, save_for_config, should_show_update_reminder,
    CheckDecision, CheckTrigger, UpdateChannel, UpdatePreferences, UpdatePreferencesLoad,
    AUTO_CHECK_INTERVAL_SECONDS, MAX_PREFERENCES_BYTES, MAX_VERSION_LENGTH, REMINDER_DEFER_SECONDS,
    UPDATE_PREFERENCES_FILE,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct WorkspaceTempDir {
    path: PathBuf,
}

impl WorkspaceTempDir {
    fn new(label: &str) -> Self {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root");
        let root = workspace_root
            .join("tmp")
            .join("um2api-s6-update-preferences");
        fs::create_dir_all(&root).expect("create workspace temp root");
        let path = root.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir(&path).expect("create workspace temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for WorkspaceTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn desktop_config_path(temp: &WorkspaceTempDir) -> PathBuf {
    temp.path().join("instance").join("desktop.json")
}

fn updates_path(config_path: &Path) -> PathBuf {
    preferences_path(config_path).expect("preferences path")
}

fn write_raw_preferences(config_path: &Path, text: &str) {
    let path = updates_path(config_path);
    fs::create_dir_all(path.parent().expect("preferences parent")).expect("create parent");
    fs::write(path, text).expect("write preferences fixture");
}

fn loaded_preferences(outcome: UpdatePreferencesLoad) -> UpdatePreferences {
    match outcome {
        UpdatePreferencesLoad::Loaded(preferences) => preferences,
        other => panic!("expected loaded preferences, got {other:?}"),
    }
}

#[test]
fn missing_preferences_use_version_defaults_without_writing() {
    let temp = WorkspaceTempDir::new("missing");
    let config_path = desktop_config_path(&temp);

    let outcome = load_for_config(&config_path, "1.4.0");
    let UpdatePreferencesLoad::Missing(preferences) = outcome else {
        panic!("missing preferences must be a first open");
    };

    assert_eq!(preferences.channel(), UpdateChannel::Stable);
    assert!(preferences.auto_check_enabled());
    assert_eq!(preferences.last_auto_check_at(), None);
    assert_eq!(preferences.deferred_version(), None);
    assert!(!config_path.parent().expect("instance dir").exists());
    assert!(!updates_path(&config_path).exists());
    let UpdatePreferencesLoad::Missing(preview) = load_for_config(&config_path, "1.4.0-rc.2")
    else {
        panic!("preview first open must also be missing");
    };
    assert_eq!(preview.channel(), UpdateChannel::Preview);
    assert!(!config_path.parent().expect("instance dir").exists());
    assert_eq!(
        decide_check(
            &UpdatePreferencesLoad::Missing(preferences),
            CheckTrigger::Automatic,
            100
        ),
        CheckDecision::Allowed
    );
}

#[test]
fn numbered_preview_and_rc_versions_default_to_preview() {
    let cases = [
        ("1.4.0", UpdateChannel::Stable),
        ("1.4.0-preview", UpdateChannel::Stable),
        ("1.4.0-rc", UpdateChannel::Stable),
        ("1.4.0-preview.beta", UpdateChannel::Stable),
        ("1.4.0-preview.1abc", UpdateChannel::Stable),
        ("1.4.0-preview.1", UpdateChannel::Preview),
        ("1.4.0-rc.12", UpdateChannel::Preview),
        ("1.4.0-preview.1+build.7", UpdateChannel::Preview),
        ("1.4.0-rc.0.extra", UpdateChannel::Preview),
        ("1.4.0+build-rc.1", UpdateChannel::Stable),
        ("1.4.0+build-preview.4", UpdateChannel::Stable),
        ("1.0.0-preview.4+tag", UpdateChannel::Preview),
        ("1.0.0-rc.1+tag", UpdateChannel::Preview),
    ];

    for (version, expected) in cases {
        assert_eq!(
            UpdateChannel::default_for_version(version),
            expected,
            "{version}"
        );
    }
}

#[test]
fn first_selection_is_saved_by_caller_and_later_upgrades_keep_it() {
    let temp = WorkspaceTempDir::new("upgrade");
    let config_path = desktop_config_path(&temp);
    let desktop_bytes = br#"{"version":2,"model_api_port":7999}"#;
    fs::create_dir_all(config_path.parent().expect("instance dir")).expect("create instance");
    fs::write(&config_path, desktop_bytes).expect("seed desktop config");

    let UpdatePreferencesLoad::Missing(mut preferences) = load_for_config(&config_path, "1.4.0")
    else {
        panic!("first load must be missing");
    };
    assert_eq!(
        preferences_path(&config_path).expect("preferences path"),
        config_path
            .parent()
            .expect("instance dir")
            .join(UPDATE_PREFERENCES_FILE)
    );
    save_for_config(&config_path, &preferences).expect("caller saves first choice");

    let upgraded_stable = loaded_preferences(load_for_config(&config_path, "2.0.0-preview.1"));
    assert_eq!(upgraded_stable.channel(), UpdateChannel::Stable);

    preferences.select_channel(UpdateChannel::Preview);
    preferences.set_auto_check(false);
    save_for_config(&config_path, &preferences).expect("save explicit switch");

    let reloaded = loaded_preferences(load_for_config(&config_path, "2.1.0"));
    assert_eq!(reloaded.channel(), UpdateChannel::Preview);
    assert!(!reloaded.auto_check_enabled());
    assert_eq!(
        fs::read(&config_path).expect("desktop bytes"),
        desktop_bytes
    );
    assert!(matches!(
        um_desktop::config::load_from(&config_path),
        um_desktop::config::LoadOutcome::Loaded(um_desktop::config::DesktopConfig { .. })
    ));

    let exported =
        um_desktop::config_migration::export_json(&um_desktop::config::DesktopConfig::default())
            .expect("export desktop settings");
    assert!(!exported.contains("auto_check"));
    assert!(!exported.contains("deferred_version"));
    assert!(!exported.contains("last_auto_check_at"));
}

#[test]
fn missing_corrupt_and_unreadable_preferences_are_distinct() {
    let temp = WorkspaceTempDir::new("outcomes");
    let config_path = desktop_config_path(&temp);
    assert!(matches!(
        load_for_config(&config_path, "1.0.0"),
        UpdatePreferencesLoad::Missing(_)
    ));

    write_raw_preferences(&config_path, "{not-json");
    assert!(matches!(
        load_for_config(&config_path, "1.0.0"),
        UpdatePreferencesLoad::Corrupt(_)
    ));

    fs::remove_file(updates_path(&config_path)).expect("remove corrupt fixture");
    fs::create_dir(updates_path(&config_path)).expect("make unreadable fixture");
    assert!(matches!(
        load_for_config(&config_path, "1.0.0"),
        UpdatePreferencesLoad::Unreadable(_)
    ));
}

#[test]
fn corrupt_and_unreadable_preferences_block_auto_network_and_never_overwrite() {
    let temp = WorkspaceTempDir::new("blocked");
    let config_path = desktop_config_path(&temp);
    let original = "{not-json".to_string();
    write_raw_preferences(&config_path, &original);

    let corrupt = load_for_config(&config_path, "1.0.0");
    assert!(matches!(
        decide_check(&corrupt, CheckTrigger::Automatic, 1_000),
        CheckDecision::PreferencesCorrupt(_)
    ));
    assert_eq!(
        decide_check(&corrupt, CheckTrigger::Manual, 1_000),
        CheckDecision::Allowed
    );
    assert!(!should_show_update_reminder(
        &corrupt,
        "2.0.0",
        CheckTrigger::Automatic,
        1_000
    ));
    assert!(should_show_update_reminder(
        &corrupt,
        "2.0.0",
        CheckTrigger::Manual,
        1_000
    ));

    let candidate = UpdatePreferences::initial_for_version("1.0.0");
    let error = save_for_config(&config_path, &candidate).expect_err("must not overwrite");
    assert!(error.contains("未覆盖"), "{error}");
    assert_eq!(
        fs::read_to_string(updates_path(&config_path)).expect("original bytes"),
        original
    );

    let unreadable_temp = WorkspaceTempDir::new("blocked-unreadable");
    let unreadable_config = desktop_config_path(&unreadable_temp);
    fs::create_dir_all(updates_path(&unreadable_config).parent().expect("parent"))
        .expect("create unreadable parent");
    fs::create_dir(updates_path(&unreadable_config)).expect("create unreadable directory");
    let unreadable = load_for_config(&unreadable_config, "1.0.0");
    assert!(matches!(
        decide_check(&unreadable, CheckTrigger::Automatic, 1_000),
        CheckDecision::PreferencesUnreadable(_)
    ));
    assert_eq!(
        decide_check(&unreadable, CheckTrigger::Manual, 1_000),
        CheckDecision::Allowed
    );
    assert!(save_for_config(&unreadable_config, &candidate).is_err());
    assert!(updates_path(&unreadable_config).is_dir());
}

#[test]
fn invalid_channel_value_is_not_echoed_in_errors() {
    let temp = WorkspaceTempDir::new("redacted");
    let config_path = desktop_config_path(&temp);
    let marker = "synthetic-secret-channel-value";
    let original = format!(r#"{{"version":1,"channel":"{marker}"}}"#);
    write_raw_preferences(&config_path, &original);

    let UpdatePreferencesLoad::Corrupt(reason) = load_for_config(&config_path, "1.0.0") else {
        panic!("invalid channel must be corrupt");
    };
    assert!(!reason.contains(marker), "{reason}");

    let candidate = UpdatePreferences::initial_for_version("1.0.0");
    let error = save_for_config(&config_path, &candidate).expect_err("must not overwrite");
    assert!(error.contains("未覆盖"), "{error}");
    assert!(!error.contains(marker), "{error}");
    assert_eq!(
        fs::read_to_string(updates_path(&config_path)).expect("original bytes"),
        original
    );
}

#[test]
fn oversized_and_schema_invalid_documents_are_corrupt() {
    let temp = WorkspaceTempDir::new("invalid");
    let config_path = desktop_config_path(&temp);

    let oversized = vec![b' '; MAX_PREFERENCES_BYTES as usize + 1];
    let path = updates_path(&config_path);
    fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
    fs::write(&path, oversized).expect("write oversized");
    let outcome = load_for_config(&config_path, "1.0.0");
    assert!(
        matches!(outcome, UpdatePreferencesLoad::Corrupt(ref reason) if reason.contains("上限")),
        "{outcome:?}"
    );

    for invalid in [
        r#"{"version":1}"#,
        r#"{"version":1,"channel":"nightly"}"#,
        r#"{"version":1,"channel":"stable","auto_check":"yes"}"#,
        r#"{"version":1,"channel":"stable","deferred_version":"1.2.3","deferred_at":10,"deferred_until":20}"#,
        r#"{"version":1,"channel":"stable","deferred_version":"","deferred_at":10,"deferred_until":86410}"#,
    ] {
        fs::write(&path, invalid).expect("write invalid fixture");
        assert!(
            matches!(
                load_for_config(&config_path, "1.0.0"),
                UpdatePreferencesLoad::Corrupt(_)
            ),
            "{invalid}"
        );
    }
}

#[test]
fn omitted_auto_check_defaults_to_allowed_but_existing_channel_is_required() {
    let temp = WorkspaceTempDir::new("defaults");
    let config_path = desktop_config_path(&temp);
    write_raw_preferences(&config_path, r#"{"version":1,"channel":"preview"}"#);

    let preferences = loaded_preferences(load_for_config(&config_path, "1.0.0"));
    assert_eq!(preferences.channel(), UpdateChannel::Preview);
    assert!(preferences.auto_check_enabled());
    assert_eq!(
        decide_check(
            &UpdatePreferencesLoad::Loaded(preferences),
            CheckTrigger::Automatic,
            10_000
        ),
        CheckDecision::Allowed
    );
}

#[test]
fn automatic_checks_run_daily_and_failed_attempts_do_not_retry_tightly() {
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    assert_eq!(AUTO_CHECK_INTERVAL_SECONDS, 86_400);

    preferences.record_automatic_check_attempt(1_000);
    let outcome = UpdatePreferencesLoad::Loaded(preferences.clone());
    assert_eq!(
        decide_check(&outcome, CheckTrigger::Automatic, 1_001),
        CheckDecision::TooSoon {
            next_allowed_at: 1_000 + AUTO_CHECK_INTERVAL_SECONDS
        }
    );
    assert_eq!(
        decide_check(&outcome, CheckTrigger::Automatic, 87_399),
        CheckDecision::TooSoon {
            next_allowed_at: 1_000 + AUTO_CHECK_INTERVAL_SECONDS
        }
    );
    assert_eq!(
        decide_check(&outcome, CheckTrigger::Automatic, 87_400),
        CheckDecision::Allowed
    );

    preferences.set_auto_check(false);
    assert_eq!(
        decide_check(
            &UpdatePreferencesLoad::Loaded(preferences),
            CheckTrigger::Automatic,
            1_000_000
        ),
        CheckDecision::Disabled
    );
}

#[test]
fn clock_rollback_does_not_lock_automatic_checks_forever() {
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    preferences.record_automatic_check_attempt(2_000_000);
    assert_eq!(
        decide_check(
            &UpdatePreferencesLoad::Loaded(preferences.clone()),
            CheckTrigger::Automatic,
            1_000_000
        ),
        CheckDecision::Allowed
    );

    preferences.record_automatic_check_attempt(1_000_000);
    assert_eq!(
        decide_check(
            &UpdatePreferencesLoad::Loaded(preferences.clone()),
            CheckTrigger::Automatic,
            1_000_001
        ),
        CheckDecision::TooSoon {
            next_allowed_at: 1_000_000 + AUTO_CHECK_INTERVAL_SECONDS
        }
    );
    assert_eq!(
        decide_check(
            &UpdatePreferencesLoad::Loaded(preferences),
            CheckTrigger::Automatic,
            1_000_000 + AUTO_CHECK_INTERVAL_SECONDS
        ),
        CheckDecision::Allowed
    );
}

#[test]
fn per_version_deferral_lasts_a_day_and_does_not_block_newer_versions() {
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    assert_eq!(REMINDER_DEFER_SECONDS, 86_400);
    preferences
        .defer_version("1.2.3", 50_000)
        .expect("defer version");

    let loaded = UpdatePreferencesLoad::Loaded(preferences.clone());
    assert!(!should_show_update_reminder(
        &loaded,
        "1.2.3",
        CheckTrigger::Automatic,
        50_001
    ));
    assert!(!should_show_update_reminder(
        &loaded,
        "1.2.3",
        CheckTrigger::Automatic,
        50_000 + REMINDER_DEFER_SECONDS - 1
    ));
    assert!(should_show_update_reminder(
        &loaded,
        "1.2.3",
        CheckTrigger::Automatic,
        50_000 + REMINDER_DEFER_SECONDS
    ));
    assert!(should_show_update_reminder(
        &loaded,
        "1.2.4",
        CheckTrigger::Automatic,
        50_001
    ));
    assert!(should_show_update_reminder(
        &loaded,
        "1.2.3",
        CheckTrigger::Manual,
        50_001
    ));
}

#[test]
fn deferral_clock_rollback_does_not_lock_the_reminder() {
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    preferences
        .defer_version("1.2.3", 100_000)
        .expect("defer version");
    let loaded = UpdatePreferencesLoad::Loaded(preferences);
    assert!(!should_show_update_reminder(
        &loaded,
        "1.2.3",
        CheckTrigger::Automatic,
        100_001
    ));
    assert!(should_show_update_reminder(
        &loaded,
        "1.2.3",
        CheckTrigger::Automatic,
        90_000
    ));
}

#[test]
fn manual_checks_ignore_disabled_schedule_and_deferral() {
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    preferences.set_auto_check(false);
    preferences.record_automatic_check_attempt(1_000);
    preferences
        .defer_version("2.0.0", 1_000)
        .expect("defer version");
    let loaded = UpdatePreferencesLoad::Loaded(preferences);

    assert_eq!(
        decide_check(&loaded, CheckTrigger::Manual, 1_001),
        CheckDecision::Allowed
    );
    assert!(should_show_update_reminder(
        &loaded,
        "2.0.0",
        CheckTrigger::Manual,
        1_001
    ));
}

#[test]
fn invalid_deferral_input_is_rejected_without_mutating_preferences() {
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    let before = preferences.clone();
    let too_long = "1".repeat(MAX_VERSION_LENGTH + 1);

    assert!(preferences.defer_version("", 100).is_err());
    assert!(preferences.defer_version("1.0.0\n", 100).is_err());
    assert!(preferences.defer_version(&too_long, 100).is_err());
    assert!(preferences.defer_version("1.0.0", i64::MAX).is_err());
    assert_eq!(preferences, before);
}

#[test]
fn explicit_save_creates_directory_atomically_and_round_trips() {
    let temp = WorkspaceTempDir::new("roundtrip");
    let config_path = desktop_config_path(&temp);
    let mut preferences = UpdatePreferences::initial_for_version("1.4.0");
    preferences.select_channel(UpdateChannel::Preview);
    preferences.set_auto_check(false);
    preferences.record_automatic_check_attempt(12_345);
    preferences
        .defer_version("2.0.0-rc.3", 12_345)
        .expect("defer version");

    assert!(!config_path.parent().expect("instance dir").exists());
    save_for_config(&config_path, &preferences).expect("save preferences");

    let path = updates_path(&config_path);
    assert!(path.is_file());
    let metadata = fs::metadata(&path).expect("metadata");
    assert!(metadata.len() <= MAX_PREFERENCES_BYTES);
    let raw = fs::read_to_string(&path).expect("read saved preferences");
    let json: serde_json::Value = serde_json::from_str(&raw).expect("saved json");
    assert_eq!(json["version"], 1);
    assert_eq!(json["channel"], "preview");
    assert_eq!(json["auto_check"], false);
    assert_eq!(json["last_auto_check_at"], 12_345);
    assert_eq!(json["deferred_version"], "2.0.0-rc.3");
    assert_eq!(json["deferred_at"], 12_345);
    assert_eq!(json["deferred_until"], 12_345 + REMINDER_DEFER_SECONDS);

    let leftovers: Vec<_> = fs::read_dir(path.parent().expect("parent"))
        .expect("read parent")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".updates-"))
        .collect();
    assert!(leftovers.is_empty());

    let reloaded = loaded_preferences(load_for_config(&config_path, "3.0.0"));
    assert_eq!(reloaded, preferences);
}

#[test]
fn unavailable_paths_do_not_write() {
    assert!(preferences_path(Path::new("desktop.json")).is_err());

    let temp = WorkspaceTempDir::new("unavailable");
    let parent_file = temp.path().join("not-a-directory");
    fs::write(&parent_file, b"fixture").expect("write parent file");
    let config_path = parent_file.join("desktop.json");
    let preferences = UpdatePreferences::initial_for_version("1.0.0");

    assert!(matches!(
        load_for_config(&config_path, "1.0.0"),
        UpdatePreferencesLoad::Unreadable(_)
    ));
    assert!(save_for_config(&config_path, &preferences).is_err());
    assert_eq!(fs::read(&parent_file).expect("parent bytes"), b"fixture");
}

#[cfg(unix)]
#[test]
fn symlinked_parents_and_files_are_rejected_without_following_or_writing() {
    use std::os::unix::fs::symlink;

    let temp = WorkspaceTempDir::new("symlink");
    let target_dir = temp.path().join("target");
    fs::create_dir(&target_dir).expect("target dir");
    let linked_dir = temp.path().join("linked-instance");
    symlink(&target_dir, &linked_dir).expect("dir symlink");
    let linked_config = linked_dir.join("desktop.json");
    let preferences = UpdatePreferences::initial_for_version("1.0.0");

    assert!(matches!(
        load_for_config(&linked_config, "1.0.0"),
        UpdatePreferencesLoad::Unreadable(_)
    ));
    assert!(save_for_config(&linked_config, &preferences).is_err());
    assert!(!target_dir.join(UPDATE_PREFERENCES_FILE).exists());

    let real_dir = temp.path().join("instance");
    fs::create_dir(&real_dir).expect("instance dir");
    let target_file = temp.path().join("target.json");
    fs::write(&target_file, b"keep").expect("target file");
    let config_path = real_dir.join("desktop.json");
    symlink(&target_file, updates_path(&config_path)).expect("file symlink");

    assert!(matches!(
        load_for_config(&config_path, "1.0.0"),
        UpdatePreferencesLoad::Unreadable(_)
    ));
    assert!(save_for_config(&config_path, &preferences).is_err());
    assert_eq!(fs::read(&target_file).expect("target bytes"), b"keep");
}

#[cfg(windows)]
fn create_windows_directory_link(target: &Path, link: &Path) {
    if std::os::windows::fs::symlink_dir(target, link).is_ok() {
        return;
    }
    let status = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .status()
        .expect("run mklink");
    assert!(status.success(), "create Windows junction");
}

#[cfg(windows)]
#[test]
fn windows_symlink_or_reparse_parent_is_rejected_without_following_or_writing() {
    let temp = WorkspaceTempDir::new("reparse");
    let target_dir = temp.path().join("target");
    fs::create_dir(&target_dir).expect("target dir");
    let linked_dir = temp.path().join("linked-instance");
    create_windows_directory_link(&target_dir, &linked_dir);
    let config_path = linked_dir.join("desktop.json");
    let preferences = UpdatePreferences::initial_for_version("1.0.0");

    assert!(matches!(
        load_for_config(&config_path, "1.0.0"),
        UpdatePreferencesLoad::Unreadable(_)
    ));
    assert!(save_for_config(&config_path, &preferences).is_err());
    assert!(!target_dir.join(UPDATE_PREFERENCES_FILE).exists());

    let final_instance = temp.path().join("instance");
    fs::create_dir(&final_instance).expect("instance dir");
    let final_config = final_instance.join("desktop.json");
    let final_target = temp.path().join("final-target");
    fs::create_dir(&final_target).expect("final target");
    create_windows_directory_link(&final_target, &updates_path(&final_config));

    assert!(matches!(
        load_for_config(&final_config, "1.0.0"),
        UpdatePreferencesLoad::Unreadable(_)
    ));
    assert!(save_for_config(&final_config, &preferences).is_err());
    assert!(!final_target.join(UPDATE_PREFERENCES_FILE).exists());
}
