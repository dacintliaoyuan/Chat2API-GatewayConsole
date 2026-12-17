#[path = "../src/updates/replace.rs"]
mod replace;

use std::fs;
use std::path::{Path, PathBuf};

const PAYLOAD: [(&str, &[u8]); 4] = [
    ("UM2API.exe", b"old-desktop"),
    ("um-gateway.exe", b"old-gateway"),
    ("ThirdParty.zip", b"old-notices"),
    ("Readme.txt", b"old-readme"),
];

fn fixture(label: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::Builder::new()
        .prefix(label)
        .tempdir()
        .expect("创建隔离测试目录");
    let portable = temp.path().join("portable");
    let staged = temp.path().join("staged");
    fs::create_dir(&portable).unwrap();
    fs::create_dir(&staged).unwrap();
    (temp, portable, staged)
}

fn write_package(root: &Path, prefix: &[u8]) {
    for (name, bytes) in PAYLOAD {
        fs::write(root.join(name), [prefix, bytes].concat()).unwrap();
    }
    fs::write(root.join("portable.flag"), b"").unwrap();
}

fn assert_payload(root: &Path, prefix: &[u8]) {
    for (name, bytes) in PAYLOAD {
        assert_eq!(fs::read(root.join(name)).unwrap(), [prefix, bytes].concat());
    }
}

fn backup_dirs(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(".um2api-update-backup-"))
        })
        .collect()
}

fn add_user_files(root: &Path) {
    fs::create_dir(root.join("data")).unwrap();
    fs::write(root.join("data").join("state.bin"), b"user-data").unwrap();
    fs::write(root.join("custom.txt"), b"keep-me").unwrap();
}

fn assert_user_files(root: &Path) {
    assert_eq!(
        fs::read(root.join("data").join("state.bin")).unwrap(),
        b"user-data"
    );
    assert_eq!(fs::read(root.join("custom.txt")).unwrap(), b"keep-me");
}

#[test]
fn replaces_payload_commits_and_preserves_user_files() {
    let (_temp, portable, staged) = fixture("replace-normal");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);

    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    assert_payload(&portable, b"new:");
    assert!(portable.join("portable.flag").is_file());
    assert!(fs::metadata(portable.join("portable.flag")).unwrap().len() == 0);
    assert_user_files(&portable);
    assert_eq!(backup_dirs(&portable).len(), 1);

    assert_eq!(transaction.commit(), replace::CommitOutcome::Success);
    assert!(backup_dirs(&portable).is_empty());
    assert_user_files(&portable);
    for (name, _) in PAYLOAD {
        assert!(!staged.join(name).exists());
    }
}

#[test]
fn rejects_second_transaction_until_first_releases_lock() {
    let (_temp, portable, staged) = fixture("replace-lock");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");

    let mut first = replace::begin(&portable, &staged, || false).unwrap();
    assert_eq!(backup_dirs(&portable).len(), 1);
    assert_payload(&portable, b"new:");
    write_package(&staged, b"second:");

    let second = replace::begin(&portable, &staged, || false);
    assert!(matches!(second, Err(replace::BeginError::Invalid(_))));
    assert_eq!(backup_dirs(&portable).len(), 1);
    assert_payload(&portable, b"new:");

    assert_eq!(first.commit(), replace::CommitOutcome::Success);
    assert_payload(&portable, b"new:");
    assert_payload(&staged, b"second:");
    assert!(backup_dirs(&portable).is_empty());

    let mut reused = replace::begin(&portable, &staged, || false).unwrap();
    assert_eq!(reused.rollback(), replace::RollbackOutcome::Success);
    assert_payload(&portable, b"new:");
    assert_payload(&staged, b"second:");
    assert!(backup_dirs(&portable).is_empty());

    {
        let _dropped = replace::begin(&portable, &staged, || false).unwrap();
    }
    assert_payload(&portable, b"new:");
    assert_payload(&staged, b"second:");
    assert!(backup_dirs(&portable).is_empty());

    let mut committed = replace::begin(&portable, &staged, || false).unwrap();
    assert_eq!(committed.commit(), replace::CommitOutcome::Success);
    assert_payload(&portable, b"second:");
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn concurrent_begin_from_another_thread_is_rejected_until_release() {
    let (_temp, portable, staged) = fixture("replace-lock-thread");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");

    let mut first = replace::begin(&portable, &staged, || false).unwrap();
    write_package(&staged, b"second:");
    let portable_for_thread = portable.clone();
    let staged_for_thread = staged.clone();
    let second = std::thread::spawn(move || {
        replace::begin(&portable_for_thread, &staged_for_thread, || false)
    })
    .join()
    .unwrap();
    assert!(matches!(second, Err(replace::BeginError::Invalid(_))));
    assert_eq!(backup_dirs(&portable).len(), 1);
    assert_payload(&portable, b"new:");

    assert_eq!(first.commit(), replace::CommitOutcome::Success);
    assert!(backup_dirs(&portable).is_empty());

    let portable_for_thread = portable.clone();
    let staged_for_thread = staged.clone();
    let mut second = std::thread::spawn(move || {
        replace::begin(&portable_for_thread, &staged_for_thread, || false).unwrap()
    })
    .join()
    .unwrap();
    assert_eq!(second.rollback(), replace::RollbackOutcome::Success);
    assert_payload(&portable, b"new:");
    assert_payload(&staged, b"second:");
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn cancellation_before_mutation_and_after_first_move_restores_immediately() {
    let (_temp, portable, staged) = fixture("replace-cancel-before");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    assert_eq!(
        replace::begin(&portable, &staged, || true).err().unwrap(),
        replace::BeginError::Cancelled {
            rollback: replace::RollbackOutcome::Success
        }
    );
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    assert!(backup_dirs(&portable).is_empty());

    let (_temp, portable, staged) = fixture("replace-cancel-middle");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let mut calls = 0;
    let result = replace::begin(&portable, &staged, || {
        calls += 1;
        calls == 4
    });
    assert_eq!(
        result.err().unwrap(),
        replace::BeginError::Cancelled {
            rollback: replace::RollbackOutcome::Success
        }
    );
    assert_eq!(calls, 4);
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    assert!(portable.join("portable.flag").is_file());
    assert!(fs::metadata(portable.join("portable.flag")).unwrap().len() == 0);
    assert_user_files(&portable);
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn explicit_and_drop_rollbacks_restore_original_and_staged_files() {
    let (_temp, portable, staged) = fixture("replace-rollback");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    assert_payload(&portable, b"new:");
    assert_eq!(transaction.rollback(), replace::RollbackOutcome::Success);
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    assert_user_files(&portable);
    assert!(backup_dirs(&portable).is_empty());
    assert_eq!(transaction.rollback(), replace::RollbackOutcome::Success);

    let (_temp, portable, staged) = fixture("replace-drop");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    {
        let _transaction = replace::begin(&portable, &staged, || false).unwrap();
        assert_payload(&portable, b"new:");
    }
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn failed_install_restores_old_files_before_returning_the_error() {
    let (_temp, portable, staged) = fixture("replace-install-failure");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let mut calls = 0;
    let result = replace::begin(&portable, &staged, || {
        calls += 1;
        if calls == 4 {
            fs::remove_file(staged.join("UM2API.exe")).unwrap();
        }
        false
    });
    assert!(matches!(
        result.unwrap_err(),
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::Success,
            ..
        }
    ));
    assert_payload(&portable, b"old:");
    assert!(portable.join("portable.flag").is_file());
    assert!(fs::metadata(portable.join("portable.flag")).unwrap().len() == 0);
    assert_user_files(&portable);
    assert!(backup_dirs(&portable).is_empty());
    assert!(!staged.join("UM2API.exe").exists());
}

#[test]
fn backup_is_reverified_before_any_new_file_is_written() {
    let (_temp, portable, staged) = fixture("replace-backup-verify");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let portable_for_callback = portable.clone();
    let mut calls = 0;
    let result = replace::begin(&portable, &staged, || {
        calls += 1;
        if calls == 4 {
            let backup = backup_dirs(&portable_for_callback)
                .into_iter()
                .next()
                .unwrap();
            fs::write(backup.join("UM2API.exe"), b"tampered-backup").unwrap();
        }
        false
    });
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::RestoreFailed(_),
            ..
        }
    ));
    assert!(!portable.join("UM2API.exe").exists());
    assert_payload(&staged, b"new:");
    let backups = backup_dirs(&portable);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read(backups[0].join("UM2API.exe")).unwrap(),
        b"tampered-backup"
    );
}

#[test]
fn rejects_equal_length_tampering_of_backup_before_new_file_write() {
    let (_temp, portable, staged) = fixture("replace-backup-equal-length");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let portable_for_callback = portable.clone();
    let mut calls = 0;
    let result = replace::begin(&portable, &staged, || {
        calls += 1;
        if calls == 4 {
            let backup = backup_dirs(&portable_for_callback)
                .into_iter()
                .next()
                .unwrap();
            fs::write(backup.join("UM2API.exe"), b"BAD:old-desktop").unwrap();
        }
        false
    });
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::RestoreFailed(_),
            ..
        }
    ));
    assert!(!portable.join("UM2API.exe").exists());
    assert_payload(&staged, b"new:");
    let backups = backup_dirs(&portable);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read(backups[0].join("UM2API.exe")).unwrap(),
        b"BAD:old-desktop"
    );
}

#[test]
fn rejects_equal_length_tampering_of_staged_file_before_move() {
    let (_temp, portable, staged) = fixture("replace-staged-equal-length");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let staged_for_callback = staged.clone();
    let mut calls = 0;
    let result = replace::begin(&portable, &staged, || {
        calls += 1;
        if calls == 4 {
            fs::write(staged_for_callback.join("UM2API.exe"), b"BAD:new-desktop").unwrap();
        }
        false
    });
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::Success,
            ..
        }
    ));
    assert_payload(&portable, b"old:");
    assert_eq!(
        fs::read(staged.join("UM2API.exe")).unwrap(),
        b"BAD:new-desktop"
    );
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn rejects_equal_length_tampering_of_installed_file_before_rollback() {
    let (_temp, portable, staged) = fixture("replace-installed-equal-length");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    fs::write(portable.join("UM2API.exe"), b"BAD:new-desktop").unwrap();
    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert_eq!(
        fs::read(portable.join("UM2API.exe")).unwrap(),
        b"BAD:new-desktop"
    );
    assert!(!staged.join("UM2API.exe").exists());
    let backups = backup_dirs(&portable);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read(backups[0].join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );
    assert_user_files(&portable);
}

#[test]
fn rejects_replaced_installed_file_identity_with_same_contents_before_rollback() {
    let (_temp, portable, staged) = fixture("replace-installed-identity");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let expected = fs::read(portable.join("UM2API.exe")).unwrap();
    fs::remove_file(portable.join("UM2API.exe")).unwrap();
    fs::write(portable.join("UM2API.exe"), expected).unwrap();
    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert_eq!(
        fs::read(portable.join("UM2API.exe")).unwrap(),
        b"new:old-desktop"
    );
    assert!(!staged.join("UM2API.exe").exists());
    let backups = backup_dirs(&portable);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read(backups[0].join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );
    assert_user_files(&portable);
}

#[test]
fn rejects_replaced_backup_file_identity_with_same_contents() {
    let (_temp, portable, staged) = fixture("replace-backup-identity");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let backup = backup_dirs(&portable).into_iter().next().unwrap();
    let backup_file = backup.join("UM2API.exe");
    let expected = fs::read(&backup_file).unwrap();
    fs::remove_file(&backup_file).unwrap();
    fs::write(&backup_file, expected).unwrap();
    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert!(!portable.join("UM2API.exe").exists());
    assert_eq!(
        fs::read(staged.join("UM2API.exe")).unwrap(),
        b"new:old-desktop"
    );
    assert_eq!(backup_dirs(&portable).len(), 1);
    assert_eq!(
        fs::read(backup.join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );
}

#[test]
fn rejects_backup_directory_identity_swap_with_identical_contents() {
    let (_temp, portable, staged) = fixture("replace-backup-dir-identity");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let backup = backup_dirs(&portable).into_iter().next().unwrap();
    let original_backup = portable.join(".um2api-update-backup-original");
    fs::rename(&backup, &original_backup).unwrap();
    fs::create_dir(&backup).unwrap();
    for (name, bytes) in PAYLOAD {
        fs::write(backup.join(name), [b"old:", bytes].concat()).unwrap();
    }
    assert!(matches!(
        transaction.commit(),
        replace::CommitOutcome::StateChanged(_)
    ));
    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert_eq!(
        fs::read(original_backup.join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );
    assert_eq!(
        fs::read(backup.join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );
}

#[test]
fn repeated_rollback_failures_preserve_unknown_file_and_incomplete_backup() {
    let (_temp, portable, staged) = fixture("replace-rollback-conflict");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    fs::write(staged.join("UM2API.exe"), b"user-new-file").unwrap();

    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert_eq!(
        fs::read(staged.join("UM2API.exe")).unwrap(),
        b"user-new-file"
    );
    assert_eq!(backup_dirs(&portable).len(), 1);
    assert_eq!(
        fs::read(backup_dirs(&portable)[0].join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );
    assert_user_files(&portable);

    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert_eq!(
        fs::read(staged.join("UM2API.exe")).unwrap(),
        b"user-new-file"
    );
    assert_eq!(backup_dirs(&portable).len(), 1);

    fs::remove_file(staged.join("UM2API.exe")).unwrap();
    assert_eq!(transaction.rollback(), replace::RollbackOutcome::Success);
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    assert_user_files(&portable);
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn mid_install_collision_is_not_overwritten_and_backup_is_preserved() {
    let (_temp, portable, staged) = fixture("replace-mid-collision");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let mut calls = 0;
    let result = replace::begin(&portable, &staged, || {
        calls += 1;
        if calls == 4 {
            fs::write(portable.join("UM2API.exe"), b"user-new-file").unwrap();
            return true;
        }
        false
    });
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::Cancelled {
            rollback: replace::RollbackOutcome::RestoreFailed(_)
        }
    ));
    assert_eq!(
        fs::read(portable.join("UM2API.exe")).unwrap(),
        b"user-new-file"
    );
    let backups = backup_dirs(&portable);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read(backups[0].join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );
}

#[test]
fn rollback_reports_cleanup_failure_separately_and_preserves_unknown_backup_file() {
    let (_temp, portable, staged) = fixture("replace-rollback-cleanup");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let portable_for_callback = portable.clone();
    let mut calls = 0;
    let result = replace::begin(&portable, &staged, || {
        calls += 1;
        if calls == 3 {
            let backup = backup_dirs(&portable_for_callback)
                .into_iter()
                .next()
                .unwrap();
            fs::write(backup.join("user-extra.txt"), b"do-not-delete").unwrap();
            return true;
        }
        false
    });
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::Cancelled {
            rollback: replace::RollbackOutcome::CleanupFailed(_)
        }
    ));
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    let backups = backup_dirs(&portable);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read(backups[0].join("user-extra.txt")).unwrap(),
        b"do-not-delete"
    );
}

#[test]
fn commit_cleanup_failure_preserves_backup_and_allows_retry() {
    let (_temp, portable, staged) = fixture("replace-commit-cleanup");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let backup = backup_dirs(&portable).into_iter().next().unwrap();
    fs::write(backup.join("user-extra.txt"), b"do-not-delete").unwrap();

    assert!(matches!(
        transaction.commit(),
        replace::CommitOutcome::CleanupFailed(_)
    ));
    assert_payload(&portable, b"new:");
    assert_eq!(backup_dirs(&portable).len(), 1);
    assert_eq!(
        fs::read(backup.join("user-extra.txt")).unwrap(),
        b"do-not-delete"
    );
    assert_eq!(
        fs::read(backup.join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );
    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::NotPending(_)
    ));

    fs::remove_file(backup.join("user-extra.txt")).unwrap();
    assert_eq!(transaction.commit(), replace::CommitOutcome::Success);
    assert!(backup_dirs(&portable).is_empty());
    assert_payload(&portable, b"new:");
}

#[test]
fn rejects_same_path_ancestor_and_traversal_paths() {
    let (_temp, portable, staged) = fixture("PRIVATE-replace-paths");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let nested = portable.join("nested-new");
    fs::create_dir(&nested).unwrap();
    write_package(&nested, b"new:");

    for result in [
        replace::begin(&portable, &portable, || false),
        replace::begin(&portable, &nested, || false),
        replace::begin(
            &portable,
            &portable.join("child").join("..").join("portable"),
            || false,
        ),
    ] {
        let error = result.err().unwrap();
        let message = error.to_string();
        assert!(matches!(error, replace::BeginError::Invalid(_)));
        assert!(!message.contains("PRIVATE"));
        assert!(!message.contains(&*portable.to_string_lossy()));
    }

    let temp = tempfile::Builder::new()
        .prefix("PRIVATE-replace-reverse-ancestor")
        .tempdir()
        .unwrap();
    let parent = temp.path().join("parent");
    let child = parent.join("child");
    fs::create_dir_all(&child).unwrap();
    write_package(&parent, b"new:");
    write_package(&child, b"old:");
    let error = replace::begin(&child, &parent, || false).err().unwrap();
    assert!(matches!(error, replace::BeginError::Invalid(_)));
    assert!(!error.to_string().contains("PRIVATE"));
}

#[test]
fn rejects_non_empty_flags_unknown_package_contents_and_bad_old_entries() {
    let (_temp, portable, staged) = fixture("replace-invalid-package");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    fs::write(portable.join("portable.flag"), b"x").unwrap();
    assert!(matches!(
        replace::begin(&portable, &staged, || false),
        Err(replace::BeginError::Invalid(_))
    ));
    fs::write(portable.join("portable.flag"), b"").unwrap();

    fs::write(staged.join("portable.flag"), b"x").unwrap();
    assert!(matches!(
        replace::begin(&portable, &staged, || false),
        Err(replace::BeginError::Invalid(_))
    ));
    fs::write(staged.join("portable.flag"), b"").unwrap();

    fs::write(staged.join("extra.txt"), b"unknown").unwrap();
    assert!(matches!(
        replace::begin(&portable, &staged, || false),
        Err(replace::BeginError::Invalid(_))
    ));
    fs::remove_file(staged.join("extra.txt")).unwrap();

    fs::remove_file(portable.join("ThirdParty.zip")).unwrap();
    fs::create_dir(portable.join("ThirdParty.zip")).unwrap();
    assert!(matches!(
        replace::begin(&portable, &staged, || false),
        Err(replace::BeginError::Invalid(_))
    ));
    assert_payload(&staged, b"new:");
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn rejects_hard_links_and_preexisting_backup_conflicts() {
    let (_temp, portable, staged) = fixture("replace-hard-link");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let outside = portable.join("custom.txt");
    fs::write(&outside, b"same-inode").unwrap();
    fs::remove_file(staged.join("ThirdParty.zip")).unwrap();
    fs::hard_link(&outside, staged.join("ThirdParty.zip")).unwrap();
    let error = replace::begin(&portable, &staged, || false).err().unwrap();
    assert!(matches!(error, replace::BeginError::Invalid(_)));
    assert!(!error.to_string().contains("custom.txt"));
    assert_payload(&portable, b"old:");
    assert!(backup_dirs(&portable).is_empty());

    let (_temp, portable, staged) = fixture("replace-backup-conflict");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let backup = portable.join(".um2api-update-backup-existing");
    fs::create_dir(&backup).unwrap();
    fs::write(backup.join("user.txt"), b"keep").unwrap();
    assert!(matches!(
        replace::begin_with_backup_name(
            &portable,
            &staged,
            ".um2api-update-backup-existing",
            || false,
        ),
        Err(replace::BeginError::Invalid(_))
    ));
    assert_eq!(fs::read(backup.join("user.txt")).unwrap(), b"keep");
    assert_payload(&portable, b"old:");
}

#[cfg(windows)]
fn make_directory_link(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("start mklink");
    assert!(status.success(), "mklink /J should create a local junction");
}

#[cfg(unix)]
fn make_directory_link(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).expect("create directory symlink");
}

#[cfg(windows)]
#[test]
fn rejects_directory_junctions_without_touching_their_target() {
    let temp = tempfile::Builder::new()
        .prefix("replace-junction")
        .tempdir()
        .unwrap();
    let portable = temp.path().join("portable");
    let target = temp.path().join("PRIVATE-target");
    fs::create_dir(&portable).unwrap();
    fs::create_dir(&target).unwrap();
    write_package(&portable, b"old:");
    write_package(&target, b"new:");
    let junction = temp.path().join("linked-staged");
    make_directory_link(&junction, &target);

    let error = replace::begin(&portable, &junction, || false)
        .err()
        .unwrap();
    let message = error.to_string();
    assert!(matches!(error, replace::BeginError::Invalid(_)));
    assert!(message.contains("链接") || message.contains("重解析点"));
    assert!(!message.contains("PRIVATE"));
    assert_payload(&portable, b"old:");
    assert_payload(&target, b"new:");
    assert!(backup_dirs(&portable).is_empty());
}

#[cfg(unix)]
#[test]
fn rejects_directory_symlinks_without_touching_their_target() {
    let temp = tempfile::Builder::new()
        .prefix("replace-symlink")
        .tempdir()
        .unwrap();
    let portable = temp.path().join("portable");
    let target = temp.path().join("PRIVATE-target");
    fs::create_dir(&portable).unwrap();
    fs::create_dir(&target).unwrap();
    write_package(&portable, b"old:");
    write_package(&target, b"new:");
    let link = temp.path().join("linked-staged");
    make_directory_link(&link, &target);

    let error = replace::begin(&portable, &link, || false).err().unwrap();
    let message = error.to_string();
    assert!(matches!(error, replace::BeginError::Invalid(_)));
    assert!(message.contains("链接"));
    assert!(!message.contains("PRIVATE"));
    assert_payload(&portable, b"old:");
    assert_payload(&target, b"new:");
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn backup_directory_replacement_is_rejected_before_old_files_move() {
    let temp = tempfile::Builder::new()
        .prefix("replace-backup-swap")
        .tempdir()
        .unwrap();
    let portable = temp.path().join("portable");
    let staged = temp.path().join("staged");
    let target = temp.path().join("backup-target");
    fs::create_dir(&portable).unwrap();
    fs::create_dir(&staged).unwrap();
    fs::create_dir(&target).unwrap();
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let backup_name = ".um2api-update-backup-injected";
    let backup = portable.join(backup_name);
    let mut calls = 0;
    let result = replace::begin_with_backup_name(&portable, &staged, backup_name, || {
        calls += 1;
        if calls == 3 {
            fs::remove_dir(&backup).unwrap();
            make_directory_link(&backup, &target);
        }
        false
    });
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::CleanupFailed(_),
            ..
        }
    ));
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    assert_user_files(&portable);
    assert!(fs::read_dir(&target).unwrap().next().is_none());
    assert_eq!(backup_dirs(&portable).len(), 1);
    fs::remove_dir(&backup).unwrap();
}

#[test]
fn root_ancestor_replacement_is_rejected_before_mutation() {
    let temp = tempfile::Builder::new()
        .prefix("replace-ancestor-swap")
        .tempdir()
        .unwrap();
    let container = temp.path().join("container");
    let portable = container.join("portable");
    let staged = container.join("staged");
    fs::create_dir(&container).unwrap();
    fs::create_dir(&portable).unwrap();
    fs::create_dir(&staged).unwrap();
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let moved = temp.path().join("moved-container");
    let mut calls = 0;
    let result = replace::begin_with_backup_name(
        &portable,
        &staged,
        ".um2api-update-backup-ancestor",
        || {
            calls += 1;
            if calls == 3 {
                fs::rename(&container, &moved).unwrap();
                make_directory_link(&container, &moved);
            }
            false
        },
    );
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::RestoreFailed(_),
            ..
        }
    ));
    assert_payload(&moved.join("portable"), b"old:");
    assert_payload(&moved.join("staged"), b"new:");
    assert_eq!(
        fs::read(moved.join("portable").join("data").join("state.bin")).unwrap(),
        b"user-data"
    );
    fs::remove_dir(&container).unwrap();
}

#[cfg(windows)]
#[test]
fn prevents_portable_root_swap_after_backup_verification_before_new_file_move() {
    let temp = tempfile::Builder::new()
        .prefix("replace-root-swap-window")
        .tempdir()
        .unwrap();
    let portable = temp.path().join("portable");
    let staged = temp.path().join("staged");
    let moved = temp.path().join("moved-portable");
    let stranger = temp.path().join("stranger-portable");
    fs::create_dir(&portable).unwrap();
    fs::create_dir(&staged).unwrap();
    fs::create_dir(&stranger).unwrap();
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    fs::write(stranger.join("custom.txt"), b"stranger-data").unwrap();
    let portable_for_callback = portable.clone();
    let moved_for_callback = moved.clone();
    let stranger_for_callback = stranger.clone();
    let backup_name = ".um2api-update-backup-window";
    let mut calls = 0;
    let mut moved_root = false;
    let result = replace::begin_with_backup_name(&portable, &staged, backup_name, || {
        calls += 1;
        if calls == 4 {
            if fs::rename(&portable_for_callback, &moved_for_callback).is_ok() {
                moved_root = true;
                if fs::rename(&stranger_for_callback, &portable_for_callback).is_ok() {
                    let _ = fs::rename(
                        moved_for_callback.join(backup_name),
                        portable_for_callback.join(backup_name),
                    );
                }
            }
        }
        false
    });
    assert!(!moved_root, "持有目录句柄期间不应允许替换便携根");
    assert_eq!(
        fs::read(stranger.join("custom.txt")).unwrap(),
        b"stranger-data"
    );
    assert!(!stranger.join("UM2API.exe").exists());
    assert!(!stranger.join(backup_name).exists());
    let mut transaction = result.unwrap();
    assert_eq!(transaction.commit(), replace::CommitOutcome::Success);
    assert_payload(&portable, b"new:");
    assert_eq!(
        fs::read(stranger.join("custom.txt")).unwrap(),
        b"stranger-data"
    );
    assert!(!stranger.join("UM2API.exe").exists());
    assert!(backup_dirs(&portable).is_empty());
}
