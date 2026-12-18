#[path = "../src/updates/replace.rs"]
mod replace;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../src/updates/staging.rs"]
mod staging;

use std::cell::Cell;
use std::fs;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::rc::Rc;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::sync::{mpsc, Arc};
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
#[cfg(windows)]
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, ReleaseMutex, WaitForSingleObject, MUTEX_ALL_ACCESS,
};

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

fn is_backup_destination(portable: &Path, path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "UM2API.exe")
        && path.parent().and_then(Path::parent) == Some(portable)
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name.to_string_lossy().starts_with(".um2api-update-backup-"))
}

#[cfg(windows)]
fn open_named_mutex(name: &str) -> OwnedHandle {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe { OpenMutexW(MUTEX_ALL_ACCESS, false, PCWSTR(wide.as_ptr())) }
        .expect("打开命名互斥体");
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

#[cfg(windows)]
fn create_abandoned_named_mutex(name: &str) -> OwnedHandle {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let keeper =
        unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }.expect("创建命名互斥体");
    let keeper = unsafe { OwnedHandle::from_raw_handle(keeper.0) };
    std::thread::spawn(move || {
        let handle = unsafe { OpenMutexW(MUTEX_ALL_ACCESS, false, PCWSTR(wide.as_ptr())) }
            .expect("线程打开命名互斥体");
        let wait = unsafe { WaitForSingleObject(handle, 0) };
        assert_eq!(wait, WAIT_OBJECT_0);
        let _owned = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    })
    .join()
    .unwrap();
    keeper
}

#[cfg(windows)]
fn assert_named_mutex_released_by(portable: &Path, release: impl FnOnce()) {
    let name = replace::windows_lock_name(portable).unwrap();
    let second = open_named_mutex(&name);
    let (result_tx, result_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let raw = HANDLE(second.as_raw_handle());
        let before = unsafe { WaitForSingleObject(raw, 0) };
        result_tx.send(before == WAIT_OBJECT_0).unwrap();
        release_rx.recv().unwrap();
        let after = unsafe { WaitForSingleObject(raw, 2000) };
        let released = unsafe { ReleaseMutex(raw) }.is_ok();
        result_tx.send(after == WAIT_OBJECT_0 && released).unwrap();
        drop(second);
    });
    let acquired_while_held = result_rx.recv().unwrap();
    release();
    release_tx.send(()).unwrap();
    let acquired_after_release = result_rx.recv().unwrap();
    waiter.join().unwrap();
    assert!(
        !acquired_while_held,
        "原事务未释放时其他线程不应获得命名互斥体"
    );
    assert!(
        acquired_after_release,
        "释放事务后其他线程应能获得命名互斥体"
    );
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
    let rejected = std::thread::spawn(move || {
        matches!(
            replace::begin(&portable_for_thread, &staged_for_thread, || false),
            Err(replace::BeginError::Invalid(_))
        )
    })
    .join()
    .unwrap();
    assert!(rejected);
    assert_eq!(backup_dirs(&portable).len(), 1);
    assert_payload(&portable, b"new:");

    assert_eq!(first.commit(), replace::CommitOutcome::Success);
    assert!(backup_dirs(&portable).is_empty());

    let portable_for_thread = portable.clone();
    let staged_for_thread = staged.clone();
    let outcome = std::thread::spawn(move || {
        let mut second =
            replace::begin(&portable_for_thread, &staged_for_thread, || false).unwrap();
        second.rollback()
    })
    .join()
    .unwrap();
    assert_eq!(outcome, replace::RollbackOutcome::Success);
    assert_payload(&portable, b"new:");
    assert_payload(&staged, b"second:");
    assert!(backup_dirs(&portable).is_empty());
}

#[cfg(windows)]
#[test]
fn windows_transaction_lock_releases_named_mutex_on_owner_thread() {
    let (_temp, portable, staged) = fixture("replace-lock-windows");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");

    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    assert_named_mutex_released_by(&portable, || {
        assert_eq!(transaction.commit(), replace::CommitOutcome::Success);
    });
    assert_payload(&portable, b"new:");
    assert!(backup_dirs(&portable).is_empty());
}

#[cfg(windows)]
#[test]
fn windows_transaction_lock_releases_abandoned_mutex_on_owner_thread() {
    let (_temp, portable, staged) = fixture("replace-lock-abandoned");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let name = replace::windows_lock_name(&portable).unwrap();
    let _keeper = create_abandoned_named_mutex(&name);

    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    assert_named_mutex_released_by(&portable, || {
        assert_eq!(transaction.rollback(), replace::RollbackOutcome::Success);
    });
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    assert!(backup_dirs(&portable).is_empty());
}

#[cfg(windows)]
#[test]
fn windows_move_denies_shared_write_while_verifying() {
    let (_temp, portable, staged) = fixture("replace-windows-move-share");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let write_checked = Arc::new(AtomicBool::new(false));
    let write_allowed = Arc::new(AtomicBool::new(false));
    let portable_for_hook = portable.clone();
    let staged_for_hook = staged.clone();
    let checked_for_hook = Arc::clone(&write_checked);
    let allowed_for_hook = Arc::clone(&write_allowed);
    let _hook = replace::set_after_move_hooks(
        move |from, to| {
            if from == staged_for_hook.join("UM2API.exe")
                && to == portable_for_hook.join("UM2API.exe")
            {
                let allowed = fs::OpenOptions::new()
                    .write(true)
                    .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
                    .open(to)
                    .is_ok();
                checked_for_hook.store(true, Ordering::SeqCst);
                allowed_for_hook.store(allowed, Ordering::SeqCst);
            }
            false
        },
        |_| {},
    );
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    assert!(write_checked.load(Ordering::SeqCst));
    assert!(
        !write_allowed.load(Ordering::SeqCst),
        "移动持有期间应拒绝共享写"
    );
    assert_eq!(transaction.commit(), replace::CommitOutcome::Success);
}

#[cfg(windows)]
#[test]
fn windows_delete_denies_shared_write_while_verifying() {
    let (_temp, portable, staged) = fixture("replace-windows-delete-share");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let write_checked = Arc::new(AtomicBool::new(false));
    let write_allowed = Arc::new(AtomicBool::new(false));
    let checked_for_hook = Arc::clone(&write_checked);
    let allowed_for_hook = Arc::clone(&write_allowed);
    let _hook = replace::set_before_delete_hook(move |path| {
        if path.file_name().is_some_and(|name| name == "UM2API.exe") {
            let allowed = fs::OpenOptions::new()
                .write(true)
                .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
                .open(path)
                .is_ok();
            checked_for_hook.store(true, Ordering::SeqCst);
            allowed_for_hook.store(allowed, Ordering::SeqCst);
        }
    });
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    assert_eq!(transaction.commit(), replace::CommitOutcome::Success);
    assert!(write_checked.load(Ordering::SeqCst));
    assert!(
        !write_allowed.load(Ordering::SeqCst),
        "删除持有期间应拒绝共享写"
    );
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
fn cancellation_during_final_validation_rolls_back_every_file() {
    let (_temp, portable, staged) = fixture("replace-cancel-final");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let mut final_checks = 0;
    let result = replace::begin(&portable, &staged, || {
        // The first check with all files in place runs just after the final move.
        // The second runs after the complete installed set has been verified.
        if PAYLOAD.iter().all(|(name, _)| !staged.join(name).exists()) {
            final_checks += 1;
            return final_checks == 2;
        }
        false
    });
    assert_eq!(final_checks, 2);
    assert!(matches!(
        result,
        Err(replace::BeginError::Cancelled {
            rollback: replace::RollbackOutcome::Success
        })
    ));
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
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
fn post_move_verify_failure_after_old_backup_move_rolls_back_with_marker() {
    let (_temp, portable, staged) = fixture("replace-post-verify-old");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let portable_for_hook = portable.clone();
    let fired = Rc::new(Cell::new(false));
    let fired_for_hook = Rc::clone(&fired);
    let _hook = replace::set_after_move_hooks(
        move |_from, to| {
            if !fired_for_hook.get() && is_backup_destination(&portable_for_hook, to) {
                fired_for_hook.set(true);
                true
            } else {
                false
            }
        },
        |_| {},
    );
    let result = replace::begin(&portable, &staged, || false);
    assert!(fired.get());
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::Success,
            ..
        }
    ));
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    assert_user_files(&portable);
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn post_move_verify_failure_after_new_install_move_rolls_back_with_marker() {
    let (_temp, portable, staged) = fixture("replace-post-verify-new");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let portable_for_hook = portable.clone();
    let staged_for_hook = staged.clone();
    let fired = Rc::new(Cell::new(false));
    let fired_for_hook = Rc::clone(&fired);
    let _hook = replace::set_after_move_hooks(
        move |from, to| {
            if !fired_for_hook.get()
                && from == staged_for_hook.join("UM2API.exe")
                && to == portable_for_hook.join("UM2API.exe")
            {
                fired_for_hook.set(true);
                true
            } else {
                false
            }
        },
        |_| {},
    );
    let result = replace::begin(&portable, &staged, || false);
    assert!(fired.get());
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::Success,
            ..
        }
    ));
    assert_payload(&portable, b"old:");
    assert_payload(&staged, b"new:");
    assert_user_files(&portable);
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn tampered_backup_after_post_move_failure_is_never_restored_or_misreported() {
    let (_temp, portable, staged) = fixture("replace-post-verify-tamper");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let portable_for_hook = portable.clone();
    let tampered = b"BAD:old-desktop".to_vec();
    let tampered_for_move = tampered.clone();
    let tampered_for_failure = tampered.clone();
    let fired = Rc::new(Cell::new(false));
    let fired_for_hook = Rc::clone(&fired);
    let _hook = replace::set_after_move_hooks(
        move |_from, to| {
            if !fired_for_hook.get() && is_backup_destination(&portable_for_hook, to) {
                fired_for_hook.set(true);
                fs::write(to, &tampered_for_move).is_err()
            } else {
                false
            }
        },
        move |path| {
            fs::write(path, &tampered_for_failure).unwrap();
        },
    );
    let result = replace::begin(&portable, &staged, || false);
    assert!(fired.get());
    assert!(matches!(
        result.err().unwrap(),
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::RestoreFailed(_),
            ..
        }
    ));
    assert!(!portable.join("UM2API.exe").exists());
    let backups = backup_dirs(&portable);
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(backups[0].join("UM2API.exe")).unwrap(), tampered);
    assert_payload(&staged, b"new:");
    assert_eq!(
        fs::read(portable.join("um-gateway.exe")).unwrap(),
        b"old:old-gateway"
    );
    assert_user_files(&portable);
}

#[test]
fn rollback_post_move_failure_with_tampered_new_never_reports_success() {
    let (_temp, portable, staged) = fixture("replace-rollback-tampered-new");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let portable_for_hook = portable.clone();
    let staged_for_hook = staged.clone();
    let tampered = b"BAD:new-desktop".to_vec();
    let tampered_for_move = tampered.clone();
    let tampered_for_failure = tampered.clone();
    let fired = Rc::new(Cell::new(false));
    let fired_for_hook = Rc::clone(&fired);
    let _hook = replace::set_after_move_hooks(
        move |from, to| {
            if !fired_for_hook.get()
                && from == portable_for_hook.join("UM2API.exe")
                && to == staged_for_hook.join("UM2API.exe")
            {
                fired_for_hook.set(true);
                fs::write(to, &tampered_for_move).is_err()
            } else {
                false
            }
        },
        move |path| {
            fs::write(path, &tampered_for_failure).unwrap();
        },
    );
    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert!(fired.get());
    assert!(!portable.join("UM2API.exe").exists());
    assert_eq!(fs::read(staged.join("UM2API.exe")).unwrap(), tampered);
    let backups = backup_dirs(&portable);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read(backups[0].join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );

    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert!(!portable.join("UM2API.exe").exists());
    assert_eq!(fs::read(staged.join("UM2API.exe")).unwrap(), tampered);
    let backups = backup_dirs(&portable);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read(backups[0].join("UM2API.exe")).unwrap(),
        b"old:old-desktop"
    );
}

#[test]
fn rollback_post_move_failure_with_tampered_old_never_reports_success() {
    let (_temp, portable, staged) = fixture("replace-rollback-tampered-old");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    add_user_files(&portable);
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let portable_for_hook = portable.clone();
    let tampered = b"BAD:old-desktop".to_vec();
    let tampered_for_move = tampered.clone();
    let tampered_for_failure = tampered.clone();
    let fired = Rc::new(Cell::new(false));
    let fired_for_hook = Rc::clone(&fired);
    let _hook = replace::set_after_move_hooks(
        move |from, to| {
            if !fired_for_hook.get()
                && to == portable_for_hook.join("UM2API.exe")
                && from.file_name().is_some_and(|name| name == "UM2API.exe")
                && from.parent().and_then(Path::parent) == Some(portable_for_hook.as_path())
                && from.parent().and_then(Path::file_name).is_some_and(|name| {
                    name.to_string_lossy().starts_with(".um2api-update-backup-")
                })
            {
                fired_for_hook.set(true);
                fs::write(to, &tampered_for_move).is_err()
            } else {
                false
            }
        },
        move |path| {
            fs::write(path, &tampered_for_failure).unwrap();
        },
    );
    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert!(fired.get());
    assert_eq!(fs::read(portable.join("UM2API.exe")).unwrap(), tampered);
    assert_payload(&staged, b"new:");
    assert_eq!(backup_dirs(&portable).len(), 1);

    assert!(matches!(
        transaction.rollback(),
        replace::RollbackOutcome::RestoreFailed(_)
    ));
    assert_eq!(fs::read(portable.join("UM2API.exe")).unwrap(), tampered);
    assert_payload(&staged, b"new:");
    assert_eq!(backup_dirs(&portable).len(), 1);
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

#[cfg(windows)]
#[test]
fn commit_protects_the_installed_set_until_the_last_backup_deletion() {
    let (_temp, portable, staged) = fixture("replace-installed-pins");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let count = Rc::new(Cell::new(0));
    let seen = count.clone();
    let root = portable.clone();
    let _hook = replace::set_before_delete_hook(move |_| {
        for name in PAYLOAD
            .iter()
            .map(|(name, _)| *name)
            .chain(["portable.flag"])
        {
            let path = root.join(name);
            assert!(
                fs::OpenOptions::new().write(true).open(&path).is_err(),
                "{name} writable"
            );
            assert!(
                fs::rename(&path, root.join("moved")).is_err(),
                "{name} movable"
            );
        }
        seen.set(seen.get() + 1);
    });
    assert_eq!(transaction.commit(), replace::CommitOutcome::Success);
    assert_eq!(count.get(), PAYLOAD.len());
    assert_payload(&portable, b"new:");
}

#[test]
fn commit_cleanup_retry_does_not_destroy_backups_when_the_installed_set_changed() {
    let (_temp, portable, staged) = fixture("replace-cleanup-recheck");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let backup = backup_dirs(&portable).pop().unwrap();
    let extra = backup.join("extra");
    fs::write(&extra, b"keep").unwrap();
    assert!(matches!(
        transaction.commit(),
        replace::CommitOutcome::CleanupFailed(_)
    ));
    fs::remove_file(extra).unwrap();
    fs::write(portable.join("Readme.txt"), b"changed after commit").unwrap();
    assert!(matches!(
        transaction.commit(),
        replace::CommitOutcome::CleanupFailed(_)
    ));
    assert_payload(&backup, b"old:");
}

#[test]
fn missing_unverified_new_file_allows_the_original_to_be_restored() {
    let (_temp, portable, staged) = fixture("replace-vanished-install");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let source = staged.join("UM2API.exe");
    let target = portable.join("UM2API.exe");
    let _hook = replace::set_after_move_hooks(
        move |from, to| from == source && to == target,
        |path| fs::remove_file(path).unwrap(),
    );
    let failure = replace::begin(&portable, &staged, || false).err().unwrap();
    assert!(matches!(
        failure,
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::Success,
            ..
        }
    ));
    assert_payload(&portable, b"old:");
    assert!(backup_dirs(&portable).is_empty());
}

#[test]
fn missing_unverified_old_file_cannot_be_reported_as_restored() {
    let (_temp, portable, staged) = fixture("replace-vanished-backup");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let source = portable.join("UM2API.exe");
    let _hook = replace::set_after_move_hooks(
        move |from, _| from == source,
        |path| fs::remove_file(path).unwrap(),
    );
    let failure = replace::begin(&portable, &staged, || false).err().unwrap();
    assert!(matches!(
        failure,
        replace::BeginError::InstallFailed {
            rollback: replace::RollbackOutcome::RestoreFailed(_),
            ..
        }
    ));
    assert!(!portable.join("UM2API.exe").exists());
    assert_eq!(backup_dirs(&portable).len(), 1);
}

#[cfg(unix)]
#[test]
fn cleanup_preserves_a_file_substituted_after_the_last_check() {
    let (temp, portable, staged) = fixture("replace-changed-before-delete");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let backup = backup_dirs(&portable).pop().unwrap();
    let path = backup.join("UM2API.exe");
    let saved = temp.path().join("saved");
    let (at, to) = (path.clone(), saved.clone());
    let hook = replace::set_before_delete_hook(move |p| {
        if p == at {
            fs::rename(p, &to).unwrap();
            fs::write(p, b"user-data").unwrap();
        }
    });
    let outcome = transaction.commit();
    drop(hook);
    assert_eq!(fs::read(&path).unwrap(), b"user-data");
    assert_eq!(fs::read(&saved).unwrap(), b"old:old-desktop");
    assert!(matches!(outcome, replace::CommitOutcome::CleanupFailed(_)));
    assert_payload(&portable, b"new:");
    fs::remove_file(&path).unwrap();
    fs::rename(saved, path).unwrap();
    assert_eq!(transaction.commit(), replace::CommitOutcome::Success);
    assert!(!backup.exists());
}

#[cfg(unix)]
#[test]
fn cleanup_preserves_a_directory_substituted_before_rmdir() {
    let (temp, portable, staged) = fixture("replace-changed-before-rmdir");
    write_package(&portable, b"old:");
    write_package(&staged, b"new:");
    let mut transaction = replace::begin(&portable, &staged, || false).unwrap();
    let backup = backup_dirs(&portable).pop().unwrap();
    let saved = temp.path().join("saved");
    let (at, to) = (backup.clone(), saved.clone());
    let hook = replace::set_before_delete_hook(move |p| {
        if p == at {
            fs::rename(p, &to).unwrap();
            fs::create_dir(p).unwrap();
        }
    });
    let outcome = transaction.commit();
    drop(hook);
    assert!(saved.is_dir() && backup.is_dir());
    assert!(matches!(outcome, replace::CommitOutcome::CleanupFailed(_)));
    assert_payload(&portable, b"new:");
    fs::remove_dir(&backup).unwrap();
    fs::rename(saved, &backup).unwrap();
    assert_eq!(transaction.commit(), replace::CommitOutcome::Success);
    assert!(!backup.exists());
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

fn remove_directory_link(link: &Path) {
    #[cfg(windows)]
    fs::remove_dir(link).expect("移除合成目录联接");
    #[cfg(unix)]
    fs::remove_file(link).expect("移除目录符号链接");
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
    remove_directory_link(&backup);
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
    remove_directory_link(&container);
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
