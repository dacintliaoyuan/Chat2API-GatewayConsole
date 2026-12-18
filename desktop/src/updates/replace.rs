//! 便携版更新文件替换内核。

#[cfg(test)]
use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
#[cfg(windows)]
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const PAYLOAD_FILES: [&str; 4] = [
    "UM2API.exe",
    "um-gateway.exe",
    "ThirdParty.zip",
    "Readme.txt",
];
const PORTABLE_FLAG: &str = "portable.flag";
const BACKUP_PREFIX: &str = ".um2api-update-backup-";

static NEXT_BACKUP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeginError {
    /// 输入、便携标记、目录或备份冲突未通过检查。
    Invalid(String),
    /// 调用者取消；内层结果说明是否已完成恢复与清理。
    Cancelled { rollback: RollbackOutcome },
    /// 移动或校验失败；内层结果说明是否已完成恢复与清理。
    InstallFailed {
        reason: String,
        rollback: RollbackOutcome,
    },
}

impl std::fmt::Display for BeginError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(reason) => formatter.write_str(reason),
            Self::Cancelled { rollback } => write!(formatter, "更新已取消，{}", rollback.text()),
            Self::InstallFailed { reason, rollback } => {
                write!(formatter, "替换失败：{reason}，{}", rollback.text())
            }
        }
    }
}

impl std::error::Error for BeginError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// 新文件已确认并清理完旧备份。
    Success,
    /// 新文件已确认，但旧备份未完整清理且已保留。
    CleanupFailed(String),
    /// 安装结果已变化，未提交，也未删除备份。
    StateChanged(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollbackOutcome {
    /// 原文件已恢复，旧备份已清理。
    Success,
    /// 原文件已恢复，但备份目录因未知内容或清理错误而保留。
    CleanupFailed(String),
    /// 原文件未完整恢复，旧备份保留。
    RestoreFailed(String),
    /// 当前阶段不允许本次转换；已回滚事务仍可重试备份清理。
    NotPending(String),
}

impl RollbackOutcome {
    fn text(&self) -> String {
        match self {
            Self::Success => "已恢复原文件".into(),
            Self::CleanupFailed(reason) => format!("已恢复原文件，但清理失败：{reason}"),
            Self::RestoreFailed(reason) => format!("恢复原文件失败：{reason}"),
            Self::NotPending(reason) => reason.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    volume: u64,
    index: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileProof {
    identity: FileIdentity,
    len: u64,
    digest: [u8; 32],
}

#[derive(Debug)]
struct Entry {
    name: &'static str,
    old: FileProof,
    new: FileProof,
    old_in_backup: bool,
    new_in_root: bool,
    old_unverified: bool,
    new_unverified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Pending,
    Committed,
    RolledBack,
}

#[derive(Debug)]
#[must_use = "替换事务在 Drop 时会尝试回滚"]
pub struct Replacement {
    portable_root: PathBuf,
    staged_root: PathBuf,
    portable_root_id: FileIdentity,
    staged_root_id: FileIdentity,
    flag: FileProof,
    marker: &'static str,
    backup_dir: Option<PathBuf>,
    backup_dir_id: Option<FileIdentity>,
    entries: Vec<Entry>,
    phase: Phase,
    lock: Option<TransactionLock>,
    #[cfg(unix)]
    identity_pins: Vec<File>,
}

#[derive(Debug)]
struct TransactionLock {
    key: (u64, u64),
    #[cfg(windows)]
    handle: Option<std::os::windows::io::OwnedHandle>,
    #[cfg(unix)]
    file: File,
    #[cfg(windows)]
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(all(unix, test))]
#[test]
fn directory_lock_rejects_a_replacement_and_releases_the_original_key() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let moved = temp.path().join("original");
    fs::create_dir(&root).unwrap();
    let expected = directory_identity(&root).unwrap();
    fs::rename(&root, &moved).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(TransactionLock::acquire(&root, expected).is_err());
    let original = TransactionLock::acquire(&moved, expected).unwrap();
    assert!(TransactionLock::acquire(&moved, expected).is_err());
    drop(original);
    assert!(TransactionLock::acquire(&moved, expected).is_ok());
}

impl TransactionLock {
    fn acquire(portable_root: &Path, identity: FileIdentity) -> Result<Self, BeginError> {
        #[cfg(windows)]
        let _ = portable_root;
        let key = (identity.volume, identity.index);
        {
            let mut active = active_roots()
                .lock()
                .map_err(|_| invalid("更新锁状态不可用"))?;
            if !active.insert(key) {
                return Err(invalid("已有更新事务正在进行"));
            }
        }

        #[cfg(windows)]
        {
            use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
            use windows::core::PCWSTR;
            use windows::Win32::Foundation::{HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT};
            use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

            let name = mutex_name(identity);
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = match unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) } {
                Ok(handle) => handle,
                Err(error) => {
                    release_active_root(key);
                    return Err(BeginError::InstallFailed {
                        reason: windows_io_reason("创建更新锁", error),
                        rollback: RollbackOutcome::Success,
                    });
                }
            };
            let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
            let wait = unsafe { WaitForSingleObject(HANDLE(handle.as_raw_handle()), 0) };
            if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
                Ok(Self {
                    key,
                    handle: Some(handle),
                    _not_send: std::marker::PhantomData,
                })
            } else if wait == WAIT_TIMEOUT {
                release_active_root(key);
                Err(invalid("已有更新事务正在进行"))
            } else {
                release_active_root(key);
                Err(BeginError::InstallFailed {
                    reason: "获取更新锁失败".into(),
                    rollback: RollbackOutcome::Success,
                })
            }
        }

        #[cfg(unix)]
        {
            use std::fs::TryLockError;

            let file = pin_directory(portable_root, identity).map_err(|reason| {
                release_active_root(key);
                BeginError::InstallFailed {
                    reason,
                    rollback: RollbackOutcome::Success,
                }
            })?;
            match file.try_lock() {
                Ok(()) => Ok(Self { key, file }),
                Err(TryLockError::WouldBlock) => {
                    release_active_root(key);
                    Err(invalid("已有更新事务正在进行"))
                }
                Err(TryLockError::Error(error)) => {
                    release_active_root(key);
                    Err(BeginError::InstallFailed {
                        reason: io_reason("获取更新锁", error),
                        rollback: RollbackOutcome::Success,
                    })
                }
            }
        }
    }
}

impl Drop for TransactionLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(handle) = self.handle.take() {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::System::Threading::ReleaseMutex;

            let _ = unsafe { ReleaseMutex(HANDLE(handle.as_raw_handle())) };
            drop(handle);
        }
        release_active_root(self.key);
    }
}

fn active_roots() -> &'static Mutex<HashSet<(u64, u64)>> {
    static ACTIVE_ROOTS: OnceLock<Mutex<HashSet<(u64, u64)>>> = OnceLock::new();
    ACTIVE_ROOTS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn release_active_root(key: (u64, u64)) {
    if let Ok(mut active) = active_roots().lock() {
        active.remove(&key);
    }
}

#[cfg(windows)]
fn mutex_name(identity: FileIdentity) -> String {
    format!(
        "Local\\um2api-update-{:08x}-{:016x}",
        identity.volume, identity.index
    )
}

#[cfg(all(test, windows))]
pub(crate) fn windows_lock_name(portable_root: &Path) -> Result<String, BeginError> {
    let identity = validate_root(portable_root)?;
    Ok(mutex_name(identity))
}

#[cfg(test)]
type AfterMoveHook = Box<dyn FnMut(&Path, &Path) -> bool>;
#[cfg(test)]
type AfterMoveFailureHook = Box<dyn FnMut(&Path)>;
#[cfg(test)]
type BeforeDeleteHook = Box<dyn FnMut(&Path)>;

#[cfg(test)]
thread_local! {
    static AFTER_MOVE_HOOK: RefCell<Option<AfterMoveHook>> = RefCell::new(None);
    static AFTER_MOVE_FAILURE_HOOK: RefCell<Option<AfterMoveFailureHook>> = RefCell::new(None);
    static BEFORE_DELETE_HOOK: RefCell<Option<BeforeDeleteHook>> = RefCell::new(None);
}

#[cfg(test)]
pub(crate) struct TestHookGuard;

#[cfg(test)]
impl Drop for TestHookGuard {
    fn drop(&mut self) {
        AFTER_MOVE_HOOK.with(|slot| {
            *slot.borrow_mut() = None;
        });
        AFTER_MOVE_FAILURE_HOOK.with(|slot| {
            *slot.borrow_mut() = None;
        });
        BEFORE_DELETE_HOOK.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

#[cfg(test)]
pub(crate) fn set_after_move_hooks(
    moved: impl FnMut(&Path, &Path) -> bool + 'static,
    after_failure: impl FnMut(&Path) + 'static,
) -> TestHookGuard {
    AFTER_MOVE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(moved));
    });
    AFTER_MOVE_FAILURE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(after_failure));
    });
    TestHookGuard
}

#[cfg(test)]
pub(crate) fn set_before_delete_hook(hook: impl FnMut(&Path) + 'static) -> TestHookGuard {
    BEFORE_DELETE_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
    TestHookGuard
}

#[cfg(test)]
fn run_after_move_hook(from: &Path, to: &Path) -> bool {
    AFTER_MOVE_HOOK.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.as_mut().is_some_and(|hook| hook(from, to))
    })
}

#[cfg(not(test))]
fn run_after_move_hook(_from: &Path, _to: &Path) -> bool {
    false
}

#[cfg(test)]
fn run_after_move_failure_hook(path: &Path) {
    AFTER_MOVE_FAILURE_HOOK.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(hook) = slot.as_mut() {
            hook(path);
        }
    });
}

#[cfg(not(test))]
fn run_after_move_failure_hook(_path: &Path) {}

#[cfg(test)]
fn run_before_delete_hook(path: &Path) {
    BEFORE_DELETE_HOOK.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(hook) = slot.as_mut() {
            hook(path);
        }
    });
}

#[cfg(not(test))]
fn run_before_delete_hook(_path: &Path) {}

#[derive(Clone, Copy)]
struct DirectoryPin<'a> {
    path: &'a Path,
    identity: FileIdentity,
    deletable: bool,
}

struct DirectoryGuard {
    #[cfg(windows)]
    handles: Vec<File>,
    #[cfg(windows)]
    deletable_index: Option<usize>,
}

#[cfg(all(windows, test))]
#[test]
fn backup_creation_never_adopts_an_existing_directory() {
    let root = tempfile::tempdir().unwrap();
    let backup = root.path().join("already-present");
    fs::create_dir(&backup).unwrap();
    let sentinel = backup.join("belongs-to-someone-else");
    fs::write(&sentinel, b"keep").unwrap();
    let mut guard = DirectoryGuard::open(&[]).unwrap();
    assert!(guard.track_new_backup(&backup).is_err());
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
    assert!(guard.deletable_index.is_none());
}

impl DirectoryGuard {
    fn open(pins: &[DirectoryPin<'_>]) -> Result<Self, String> {
        #[cfg(windows)]
        {
            let mut handles = Vec::new();
            let mut deletable_index = None;
            for pin in pins {
                let ancestors: Vec<&Path> = pin
                    .path
                    .ancestors()
                    .filter(|path| !path.as_os_str().is_empty())
                    .collect();
                let count = ancestors.len();
                for (index, ancestor) in ancestors.into_iter().rev().enumerate() {
                    let is_leaf = index + 1 == count;
                    let allow_delete = is_leaf && pin.deletable;
                    let expected = if is_leaf { Some(pin.identity) } else { None };
                    let (handle, _) =
                        open_verified_directory_handle(ancestor, allow_delete, expected)?;
                    if allow_delete {
                        deletable_index = Some(handles.len());
                    }
                    handles.push(handle);
                }
            }
            Ok(Self {
                handles,
                deletable_index,
            })
        }
        #[cfg(not(windows))]
        {
            for pin in pins {
                if checked_root_identity(pin.path)? != pin.identity {
                    return Err("目录身份发生变化".into());
                }
            }
            Ok(Self {})
        }
    }

    #[cfg(windows)]
    fn track_new_backup(&mut self, backup_dir: &Path) -> Result<FileIdentity, BeginError> {
        // 直接验证创建时取得的句柄，避免按路径重新打开时接管同名目录。
        let handle = File::from(super::staging::create_locked_directory(backup_dir).map_err(
            |error| BeginError::InstallFailed {
                reason: io_reason("创建备份目录", error),
                rollback: RollbackOutcome::Success,
            },
        )?);
        let identity =
            directory_handle_identity(&handle).map_err(|reason| BeginError::InstallFailed {
                reason,
                rollback: RollbackOutcome::CleanupFailed("备份目录身份校验失败，已保留".into()),
            })?;
        self.deletable_index = Some(self.handles.len());
        self.handles.push(handle);
        Ok(identity)
    }

    #[cfg(not(windows))]
    fn track_new_backup(&mut self, backup_dir: &Path) -> Result<FileIdentity, String> {
        directory_identity(backup_dir)
    }

    #[cfg(windows)]
    fn backup_identity(&self) -> Result<FileIdentity, String> {
        let index = self.deletable_index.ok_or("备份目录句柄记录缺失")?;
        let handle = self.handles.get(index).ok_or("备份目录句柄记录缺失")?;
        directory_handle_identity(handle)
    }

    #[cfg(windows)]
    fn delete_empty_backup(&mut self) -> Result<(), String> {
        use std::ffi::c_void;
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            FileDispositionInfoEx, SetFileInformationByHandle, FILE_DISPOSITION_FLAG_DELETE,
            FILE_DISPOSITION_INFO_EX,
        };

        let index = self.deletable_index.take().ok_or("备份目录句柄记录缺失")?;
        let handle = self.handles.swap_remove(index);
        let mut disposition = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE,
        };
        unsafe {
            SetFileInformationByHandle(
                HANDLE(handle.as_raw_handle()),
                FileDispositionInfoEx,
                &mut disposition as *mut _ as *const c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        }
        .map_err(|error| windows_io_reason("清理备份目录", error))?;
        drop(handle);
        Ok(())
    }

    #[cfg(not(windows))]
    fn delete_empty_backup(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// 校验两端目录并执行同盘、不覆盖替换；成功后等待 `commit` 或 `rollback`。
pub fn begin<F>(
    portable_root: &Path,
    staged_root: &Path,
    cancelled: F,
) -> Result<Replacement, BeginError>
where
    F: FnMut() -> bool,
{
    let backup_name = format!(
        "{BACKUP_PREFIX}{}-{}",
        std::process::id(),
        NEXT_BACKUP.fetch_add(1, Ordering::Relaxed)
    );
    begin_named(portable_root, staged_root, &backup_name, cancelled)
}

#[cfg(test)]
pub(crate) fn begin_with_backup_name<F>(
    portable_root: &Path,
    staged_root: &Path,
    backup_name: &str,
    cancelled: F,
) -> Result<Replacement, BeginError>
where
    F: FnMut() -> bool,
{
    begin_named(portable_root, staged_root, backup_name, cancelled)
}

fn begin_named<F>(
    portable_root: &Path,
    staged_root: &Path,
    backup_name: &str,
    cancelled: F,
) -> Result<Replacement, BeginError>
where
    F: FnMut() -> bool,
{
    begin_checked(portable_root, staged_root, backup_name, None, cancelled)
}

#[derive(Clone, Copy)]
struct Recovery<'a> {
    installed: &'a [(&'static str, [u8; 32])],
    original: &'a [(&'static str, [u8; 32])],
}

/// 安装器已写入文件但新版未确认启动时，仍使用同一套按文件身份逐个替换的事务。
pub(super) fn restore_installed(
    root: &Path,
    backup: &Path,
    installed: &[(&'static str, [u8; 32])],
    original: &[(&'static str, [u8; 32])],
) -> Result<Replacement, BeginError> {
    let name = format!(
        "{BACKUP_PREFIX}{}-{}",
        std::process::id(),
        NEXT_BACKUP.fetch_add(1, Ordering::Relaxed)
    );
    begin_checked(
        root,
        backup,
        &name,
        Some(Recovery {
            installed,
            original,
        }),
        || false,
    )
}

fn check_hashes(proofs: &[FileProof], expected: &[(&str, [u8; 32])]) -> Result<(), BeginError> {
    if proofs.len() != PAYLOAD_FILES.len()
        || expected.len() != PAYLOAD_FILES.len()
        || !proofs
            .iter()
            .zip(expected)
            .zip(PAYLOAD_FILES)
            .all(|((file, (name, digest)), key)| key == *name && file.digest == *digest)
    {
        return Err(invalid("安装文件或恢复副本已改变，未执行覆盖"));
    }
    Ok(())
}

fn begin_checked<F>(
    portable_root: &Path,
    staged_root: &Path,
    backup_name: &str,
    recovery: Option<Recovery<'_>>,
    mut cancelled: F,
) -> Result<Replacement, BeginError>
where
    F: FnMut() -> bool,
{
    if cancelled() {
        return Err(BeginError::Cancelled {
            rollback: RollbackOutcome::Success,
        });
    }

    let portable_root_id = validate_root(portable_root)?;
    let lock = TransactionLock::acquire(portable_root, portable_root_id)?;
    if checked_root_identity(portable_root).map_err(invalid)? != portable_root_id {
        return Err(invalid("原目录身份发生变化"));
    }
    let staged_root_id = validate_root(staged_root)?;
    if portable_root_id == staged_root_id
        || is_ancestor(portable_root_id, staged_root)
        || is_ancestor(staged_root_id, portable_root)
    {
        return Err(invalid("原目录与新目录必须相互独立"));
    }
    if portable_root_id.volume != staged_root_id.volume {
        return Err(invalid("原目录与新目录必须在同一文件系统"));
    }

    let validation_guard = DirectoryGuard::open(&[
        DirectoryPin {
            path: portable_root,
            identity: portable_root_id,
            deletable: false,
        },
        DirectoryPin {
            path: staged_root,
            identity: staged_root_id,
            deletable: false,
        },
    ])
    .map_err(invalid)?;
    let (marker, flag) = if recovery.is_some() {
        const UNINSTALL: &str = "unins000.dat";
        if !matches!(fs::symlink_metadata(portable_root.join(PORTABLE_FLAG)),Err(e) if e.kind()==io::ErrorKind::NotFound)
        {
            return Err(invalid("安装目录意外出现便携标记或无法确认目录类型"));
        }
        (
            UNINSTALL,
            file_proof(&portable_root.join(UNINSTALL)).map_err(invalid)?,
        )
    } else {
        (PORTABLE_FLAG, validate_flag(portable_root)?)
    };
    let old = validate_old_files(portable_root, portable_root_id)?;
    let new = validate_new_package(staged_root, staged_root_id)?;
    if let Some(check) = recovery {
        check_hashes(&old, check.installed)?;
        check_hashes(&new, check.original)?;
    }
    validate_backup_name(backup_name)?;
    let backup_path = portable_root.join(backup_name);
    match fs::symlink_metadata(&backup_path) {
        Ok(_) => return Err(invalid("备份目录已存在")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(BeginError::InstallFailed {
                reason: io_reason("检查备份目录", error),
                rollback: RollbackOutcome::Success,
            });
        }
    }
    // Unix 允许移除仍然打开的文件。持有原件能防止 inode 在提交或回滚前被复用。
    #[cfg(unix)]
    let mut identity_pins = {
        let mut pins = Vec::with_capacity(2 + old.len() + new.len());
        pins.push(hold_identity(&portable_root.join(marker), flag.identity).map_err(invalid)?);
        for (root, proofs) in [(portable_root, &old), (staged_root, &new)] {
            for (name, proof) in PAYLOAD_FILES.iter().zip(proofs) {
                pins.push(hold_identity(&root.join(name), proof.identity).map_err(invalid)?);
            }
        }
        pins
    };
    drop(validation_guard);
    if cancelled() {
        return Err(BeginError::Cancelled {
            rollback: RollbackOutcome::Success,
        });
    }
    let mut creation_guard = DirectoryGuard::open(&[DirectoryPin {
        path: portable_root,
        identity: portable_root_id,
        deletable: false,
    }])
    .map_err(|reason| BeginError::InstallFailed {
        reason,
        rollback: RollbackOutcome::Success,
    })?;
    #[cfg(windows)]
    let backup_dir_id = creation_guard.track_new_backup(&backup_path)?;
    #[cfg(not(windows))]
    if let Err(error) = fs::create_dir(&backup_path) {
        let reason = io_reason("创建备份目录", error);
        return Err(BeginError::InstallFailed {
            reason,
            rollback: RollbackOutcome::Success,
        });
    }
    #[cfg(not(windows))]
    let backup_dir_id = match creation_guard.track_new_backup(&backup_path) {
        Ok(identity) => identity,
        Err(reason) => {
            return Err(BeginError::InstallFailed {
                reason,
                rollback: RollbackOutcome::CleanupFailed("备份目录身份校验失败，已保留".into()),
            });
        }
    };
    #[cfg(unix)]
    identity_pins.push(
        pin_directory(&backup_path, backup_dir_id).map_err(|reason| BeginError::InstallFailed {
            reason,
            rollback: RollbackOutcome::CleanupFailed("备份目录身份校验失败，已保留".into()),
        })?,
    );
    drop(creation_guard);

    let entries = PAYLOAD_FILES
        .iter()
        .zip(old)
        .zip(new)
        .map(|((name, old), new)| Entry {
            name,
            old,
            new,
            old_in_backup: false,
            new_in_root: false,
            old_unverified: false,
            new_unverified: false,
        })
        .collect();
    let mut transaction = Replacement {
        portable_root: portable_root.to_owned(),
        staged_root: staged_root.to_owned(),
        portable_root_id,
        staged_root_id,
        flag,
        marker,
        backup_dir: Some(backup_path),
        backup_dir_id: Some(backup_dir_id),
        entries,
        phase: Phase::Pending,
        lock: Some(lock),
        #[cfg(unix)]
        identity_pins,
    };
    match transaction.install(&mut cancelled) {
        Ok(()) => Ok(transaction),
        Err(InstallError::Cancelled) => {
            let rollback = transaction.rollback();
            Err(BeginError::Cancelled { rollback })
        }
        Err(InstallError::Failed(reason)) => {
            let rollback = transaction.rollback();
            Err(BeginError::InstallFailed { reason, rollback })
        }
    }
}

enum InstallError {
    Cancelled,
    Failed(String),
}

impl Replacement {
    /// 确认新文件仍归属本次替换后清理旧备份；清理失败会保留备份。
    pub fn commit(&mut self) -> CommitOutcome {
        self.commit_after(|| Ok(()))
    }

    /// 必须先把已核验的交接写入子进程，再释放旧文件。
    /// 管道断开时仍处于 Pending，调用者可以完整回滚。
    pub(super) fn commit_after(
        &mut self,
        accept: impl FnOnce() -> Result<(), String>,
    ) -> CommitOutcome {
        // 清理重试也必须重新核对并持有整套新文件，直到最后一份旧备份处理完。
        let _installed = match self.phase {
            Phase::RolledBack => {
                return CommitOutcome::StateChanged("事务已回滚，不能提交".into());
            }
            Phase::Pending => {
                let installed = match self.guard_all().and_then(|_guard| self.verify_installed()) {
                    Ok(installed) => installed,
                    Err(reason) => return CommitOutcome::StateChanged(reason),
                };
                if let Err(reason) = accept() {
                    return CommitOutcome::StateChanged(reason);
                }
                self.phase = Phase::Committed;
                installed
            }
            Phase::Committed if self.backup_dir.is_none() => return CommitOutcome::Success,
            Phase::Committed => match self.pin_installed() {
                Ok(installed) => installed,
                Err(reason) => return CommitOutcome::CleanupFailed(reason),
            },
        };
        match self.cleanup_backup() {
            Ok(()) => {
                self.release_lock();
                CommitOutcome::Success
            }
            Err(reason) => CommitOutcome::CleanupFailed(reason),
        }
    }

    /// 按相反顺序恢复原文件；未知归属路径不覆盖，未完成的备份不删除。
    pub fn rollback(&mut self) -> RollbackOutcome {
        match self.phase {
            Phase::Committed => {
                return RollbackOutcome::NotPending("事务已提交，不能再回滚".into());
            }
            Phase::RolledBack => return self.cleanup_after_restore(),
            Phase::Pending => {}
        }

        let has_backup = self.entries.iter().any(|entry| entry.old_in_backup);
        let guard = if has_backup {
            self.guard_all()
        } else {
            self.guard_roots()
        };
        let guard = match guard {
            Ok(guard) => guard,
            Err(reason) => return RollbackOutcome::RestoreFailed(reason),
        };

        let mut failure = None;
        for index in (0..self.entries.len()).rev() {
            if let Err(reason) = self.verify_roots() {
                failure.get_or_insert(reason);
                continue;
            }
            if self.entries[index].old_in_backup {
                if let Err(reason) = self.verify_backup_dir() {
                    failure.get_or_insert(reason);
                    continue;
                }
            }
            if let Err(reason) = self.verify_unverified(index) {
                failure.get_or_insert(reason);
                continue;
            }
            let name = self.entries[index].name;
            let root_path = self.portable_root.join(name);
            let staged_path = self.staged_root.join(name);
            let backup_path = self.backup_dir.as_ref().map(|dir| dir.join(name));
            let entry = &mut self.entries[index];
            if entry.new_in_root {
                match fs::symlink_metadata(&root_path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        entry.new_in_root = false;
                        entry.new_unverified = false;
                    }
                    Err(error) => {
                        failure.get_or_insert(io_reason("检查新文件", error));
                        continue;
                    }
                    Ok(_) => {
                        let expected = entry.new;
                        let result =
                            move_verified_no_replace(&root_path, &staged_path, expected, || {
                                entry.new_in_root = false;
                                entry.new_unverified = true;
                            });
                        if let Err(reason) = result {
                            failure.get_or_insert(reason);
                            continue;
                        }
                        entry.new_unverified = false;
                    }
                }
            }
            if entry.old_in_backup {
                let Some(backup_path) = backup_path.as_deref() else {
                    failure.get_or_insert("备份目录记录缺失，未覆盖".into());
                    continue;
                };
                let expected = entry.old;
                let result = move_verified_no_replace(backup_path, &root_path, expected, || {
                    entry.old_in_backup = false;
                    entry.old_unverified = true;
                });
                if let Err(reason) = result {
                    failure.get_or_insert(reason);
                    continue;
                }
                entry.old_unverified = false;
            }
        }
        drop(guard);

        if let Some(reason) = failure {
            return RollbackOutcome::RestoreFailed(reason);
        }
        self.phase = Phase::RolledBack;
        self.cleanup_after_restore()
    }

    fn install(&mut self, cancelled: &mut impl FnMut() -> bool) -> Result<(), InstallError> {
        for index in 0..self.entries.len() {
            if cancelled() {
                return Err(InstallError::Cancelled);
            }
            let guard = self.guard_all().map_err(InstallError::Failed)?;
            self.verify_roots().map_err(InstallError::Failed)?;
            self.verify_flag().map_err(InstallError::Failed)?;
            self.verify_backup_dir().map_err(InstallError::Failed)?;

            let name = self.entries[index].name;
            let root_path = self.portable_root.join(name);
            let staged_path = self.staged_root.join(name);
            let backup_path = self
                .backup_dir
                .as_ref()
                .expect("备份目录在事务期间存在")
                .join(name);

            match file_proof(&root_path) {
                Ok(proof) if proof == self.entries[index].old => {}
                Ok(_) => return Err(InstallError::Failed("原文件身份发生变化".into())),
                Err(reason) => return Err(InstallError::Failed(reason)),
            }
            match fs::symlink_metadata(&backup_path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Ok(_) => return Err(InstallError::Failed("备份路径已存在".into())),
                Err(error) => {
                    return Err(InstallError::Failed(io_reason("检查备份路径", error)));
                }
            }
            let expected = self.entries[index].old;
            let result = move_verified_no_replace(&root_path, &backup_path, expected, || {
                let entry = &mut self.entries[index];
                entry.old_in_backup = true;
                entry.old_unverified = true;
            });
            match result {
                Ok(()) => self.entries[index].old_unverified = false,
                Err(reason) => return Err(InstallError::Failed(reason)),
            }
            self.verify_backup_dir().map_err(InstallError::Failed)?;
            verify_proof(&backup_path, self.entries[index].old).map_err(InstallError::Failed)?;

            if cancelled() {
                return Err(InstallError::Cancelled);
            }
            self.verify_backup_dir().map_err(InstallError::Failed)?;
            verify_proof(&backup_path, self.entries[index].old).map_err(InstallError::Failed)?;
            verify_proof(&staged_path, self.entries[index].new).map_err(InstallError::Failed)?;
            let expected = self.entries[index].new;
            let result = move_verified_no_replace(&staged_path, &root_path, expected, || {
                let entry = &mut self.entries[index];
                entry.new_in_root = true;
                entry.new_unverified = true;
            });
            match result {
                Ok(()) => self.entries[index].new_unverified = false,
                Err(reason) => return Err(InstallError::Failed(reason)),
            }
            verify_proof(&root_path, self.entries[index].new).map_err(InstallError::Failed)?;
            if cancelled() {
                return Err(InstallError::Cancelled);
            }
            drop(guard);
        }
        let guard = self.guard_all().map_err(InstallError::Failed)?;
        self.verify_installed().map_err(InstallError::Failed)?;
        drop(guard);
        if cancelled() {
            return Err(InstallError::Cancelled);
        }
        Ok(())
    }

    fn verify_roots(&self) -> Result<(), String> {
        if checked_root_identity(&self.portable_root)? != self.portable_root_id {
            return Err("原目录身份发生变化".into());
        }
        if checked_root_identity(&self.staged_root)? != self.staged_root_id {
            return Err("新目录身份发生变化".into());
        }
        Ok(())
    }

    fn verify_unverified(&mut self, index: usize) -> Result<(), String> {
        let name = self.entries[index].name;
        let root_path = self.portable_root.join(name);
        let staged_path = self.staged_root.join(name);
        let backup_path = self.backup_dir.as_ref().map(|dir| dir.join(name));
        let entry = &mut self.entries[index];
        if entry.new_unverified {
            let path = if entry.new_in_root {
                &root_path
            } else {
                &staged_path
            };
            // 新文件消失时原件仍可恢复。现存的未知文件和缺失的原件均不能略过。
            match fs::symlink_metadata(path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    entry.new_in_root = false;
                }
                Err(error) => return Err(io_reason("检查新文件", error)),
                Ok(_) => verify_proof(path, entry.new)?,
            }
            entry.new_unverified = false;
        }
        if entry.old_unverified {
            let path = if entry.old_in_backup {
                backup_path.as_deref().ok_or("备份目录记录缺失")?
            } else {
                &root_path
            };
            verify_proof(path, entry.old)?;
            entry.old_unverified = false;
        }
        Ok(())
    }

    fn guard_roots(&self) -> Result<DirectoryGuard, String> {
        DirectoryGuard::open(&[
            DirectoryPin {
                path: &self.portable_root,
                identity: self.portable_root_id,
                deletable: false,
            },
            DirectoryPin {
                path: &self.staged_root,
                identity: self.staged_root_id,
                deletable: false,
            },
        ])
    }

    fn guard_all(&self) -> Result<DirectoryGuard, String> {
        let backup_dir = self.backup_dir.as_ref().ok_or("备份目录记录缺失")?;
        let expected = self.backup_dir_id.ok_or("备份目录身份记录缺失")?;
        DirectoryGuard::open(&[
            DirectoryPin {
                path: &self.portable_root,
                identity: self.portable_root_id,
                deletable: false,
            },
            DirectoryPin {
                path: &self.staged_root,
                identity: self.staged_root_id,
                deletable: false,
            },
            DirectoryPin {
                path: backup_dir,
                identity: expected,
                deletable: false,
            },
        ])
    }

    fn guard_cleanup(&self) -> Result<DirectoryGuard, String> {
        let backup_dir = self.backup_dir.as_ref().ok_or("备份目录记录缺失")?;
        let expected = self.backup_dir_id.ok_or("备份目录身份记录缺失")?;
        DirectoryGuard::open(&[
            DirectoryPin {
                path: &self.portable_root,
                identity: self.portable_root_id,
                deletable: false,
            },
            DirectoryPin {
                path: backup_dir,
                identity: expected,
                deletable: true,
            },
        ])
    }

    fn verify_backup_dir(&self) -> Result<(), String> {
        let backup_dir = self.backup_dir.as_ref().ok_or("备份目录记录缺失")?;
        let expected = self.backup_dir_id.ok_or("备份目录身份记录缺失")?;
        if directory_identity(backup_dir)? != expected {
            return Err("备份目录身份发生变化".into());
        }
        Ok(())
    }

    fn verify_flag(&self) -> Result<(), String> {
        verify_proof(&self.portable_root.join(self.marker), self.flag)
    }

    fn pin_installed(&self) -> Result<(DirectoryGuard, Vec<File>), String> {
        let root = DirectoryGuard::open(&[DirectoryPin {
            path: &self.portable_root,
            identity: self.portable_root_id,
            deletable: false,
        }])?;
        let mut files = Vec::with_capacity(self.entries.len() + 1);
        files.push(pin_verified_file(
            &self.portable_root.join(self.marker),
            self.flag,
        )?);
        for entry in &self.entries {
            files.push(pin_verified_file(
                &self.portable_root.join(entry.name),
                entry.new,
            )?);
        }
        Ok((root, files))
    }

    fn verify_installed(&self) -> Result<(DirectoryGuard, Vec<File>), String> {
        self.verify_roots()?;
        let installed = self.pin_installed()?;
        self.verify_backup_dir()?;
        for entry in &self.entries {
            if !entry.old_in_backup {
                return Err("旧文件备份不完整".into());
            }
            let backup_path = self
                .backup_dir
                .as_ref()
                .ok_or("备份目录记录缺失")?
                .join(entry.name);
            verify_proof(&backup_path, entry.old)?;
        }
        Ok(installed)
    }

    fn cleanup_after_restore(&mut self) -> RollbackOutcome {
        match self.cleanup_backup() {
            Ok(()) => {
                self.release_lock();
                RollbackOutcome::Success
            }
            Err(reason) => RollbackOutcome::CleanupFailed(reason),
        }
    }

    fn release_lock(&mut self) {
        #[cfg(unix)]
        self.identity_pins.clear();
        self.lock = None;
    }

    fn cleanup_backup(&mut self) -> Result<(), String> {
        let Some(backup_dir) = self.backup_dir.clone() else {
            return Ok(());
        };
        let expected: Vec<(&'static str, FileProof)> = self
            .entries
            .iter()
            .filter(|entry| entry.old_in_backup)
            .map(|entry| (entry.name, entry.old))
            .collect();
        let metadata = match fs::symlink_metadata(&backup_dir) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound && expected.is_empty() => {
                self.backup_dir = None;
                self.backup_dir_id = None;
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err("旧备份目录缺失，未删除其他文件".into());
            }
            Err(error) => return Err(io_reason("检查备份目录", error)),
        };
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err("备份路径不再是普通目录，已保留".into());
        }
        let expected_id = self.backup_dir_id.ok_or("备份目录身份记录缺失")?;
        let guard = self.guard_cleanup()?;
        #[cfg(windows)]
        if guard.backup_identity()? != expected_id {
            return Err("备份目录身份发生变化，已保留".into());
        }
        #[cfg(unix)]
        let _backup = pin_directory(&backup_dir, expected_id)?;

        let mut actual = HashSet::new();
        let entries =
            fs::read_dir(&backup_dir).map_err(|error| io_reason("读取备份目录", error))?;
        for entry in entries {
            let entry = entry.map_err(|error| io_reason("读取备份目录", error))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "备份目录出现未知内容，已保留".to_string())?;
            if !expected
                .iter()
                .any(|(expected_name, _)| *expected_name == name)
                || !actual.insert(name)
            {
                return Err("备份目录出现未知内容，已保留".into());
            }
        }
        if actual.len() != expected.len()
            || expected.iter().any(|(name, _)| !actual.contains(*name))
        {
            return Err("旧备份不完整，已保留".into());
        }
        for (name, proof) in &expected {
            verify_proof(&backup_dir.join(name), *proof)?;
        }
        for index in 0..self.entries.len() {
            if !self.entries[index].old_in_backup {
                continue;
            }
            let name = self.entries[index].name;
            let path = backup_dir.join(name);
            let proof = self.entries[index].old;
            #[cfg(windows)]
            remove_verified_file(&path, proof)?;
            #[cfg(unix)]
            {
                let _pin = pin_verified_file(&path, proof)?;
                remove_quarantined(
                    &path,
                    expected_id,
                    |p| verify_proof(p, proof),
                    |p| fs::remove_file(p),
                )?;
            }
            self.entries[index].old_in_backup = false;
            self.entries[index].old_unverified = false;
        }
        #[cfg(windows)]
        {
            let mut guard = guard;
            guard.delete_empty_backup()?;
        }
        #[cfg(unix)]
        {
            remove_quarantined(
                &backup_dir,
                self.portable_root_id,
                |p| {
                    if directory_identity(p)? != expected_id {
                        return Err("备份目录身份发生变化，已保留".into());
                    }
                    Ok(())
                },
                |p| fs::remove_dir(p),
            )?;
            drop(guard);
        }
        self.backup_dir = None;
        self.backup_dir_id = None;
        Ok(())
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        if self.phase != Phase::Committed {
            let _ = self.rollback();
        }
    }
}

fn invalid(reason: impl Into<String>) -> BeginError {
    BeginError::Invalid(reason.into())
}

fn validate_root(root: &Path) -> Result<FileIdentity, BeginError> {
    checked_root_identity(root).map_err(invalid)
}

fn checked_root_identity(root: &Path) -> Result<FileIdentity, String> {
    validate_local_absolute(root).map_err(|error| error.to_string())?;
    let ancestors: Vec<&Path> = root.ancestors().collect();
    for ancestor in ancestors.into_iter().rev() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let metadata =
            fs::symlink_metadata(ancestor).map_err(|error| io_reason("检查目录", error))?;
        if is_link_like(&metadata) {
            return Err("路径包含链接或重解析点".into());
        }
        if !metadata.is_dir() {
            return Err("路径包含非目录".into());
        }
    }
    directory_identity(root)
}

fn validate_flag(root: &Path) -> Result<FileProof, BeginError> {
    let proof = file_proof(&root.join(PORTABLE_FLAG)).map_err(invalid)?;
    if proof.len != 0 {
        return Err(invalid("便携标记不是空文件"));
    }
    Ok(proof)
}

fn validate_old_files(root: &Path, root_id: FileIdentity) -> Result<Vec<FileProof>, BeginError> {
    PAYLOAD_FILES
        .iter()
        .map(|name| {
            let proof = file_proof(&root.join(name)).map_err(invalid)?;
            if proof.identity.volume != root_id.volume {
                return Err(invalid("原文件不在同一文件系统"));
            }
            Ok(proof)
        })
        .collect()
}

fn validate_new_package(root: &Path, root_id: FileIdentity) -> Result<Vec<FileProof>, BeginError> {
    let mut found = HashSet::new();
    let entries = fs::read_dir(root).map_err(|error| invalid(io_reason("读取新目录", error)))?;
    for entry in entries {
        let entry = entry.map_err(|error| invalid(io_reason("读取新目录", error)))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("新目录包含未知内容"))?;
        if !is_package_name(&name) || !found.insert(name) {
            return Err(invalid("新目录包含未知内容"));
        }
    }
    if found.len() != PAYLOAD_FILES.len() + 1 {
        return Err(invalid("新目录内容不完整"));
    }
    let flag = validate_flag(root)?;
    if flag.identity.volume != root_id.volume {
        return Err(invalid("新目录文件不在同一文件系统"));
    }
    let payload = PAYLOAD_FILES
        .iter()
        .map(|name| {
            let proof = file_proof(&root.join(name)).map_err(invalid)?;
            if proof.identity.volume != root_id.volume {
                return Err(invalid("新目录文件不在同一文件系统"));
            }
            Ok(proof)
        })
        .collect::<Result<Vec<_>, BeginError>>()?;
    Ok(payload)
}

fn validate_backup_name(name: &str) -> Result<(), BeginError> {
    if !name.starts_with(BACKUP_PREFIX)
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
    {
        return Err(invalid("备份目录名不正确"));
    }
    Ok(())
}

fn is_package_name(name: &str) -> bool {
    PAYLOAD_FILES.contains(&name) || name == PORTABLE_FLAG
}

fn is_ancestor(ancestor_id: FileIdentity, candidate: &Path) -> bool {
    candidate.ancestors().any(|path| {
        if path.as_os_str().is_empty() {
            return false;
        }
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return false;
        };
        inspect_path_identity(path, &metadata)
            .ok()
            .is_some_and(|(identity, _)| identity == ancestor_id)
    })
}

fn file_proof(path: &Path) -> Result<FileProof, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_reason("检查文件", error))?;
    check_regular_metadata(&metadata)?;
    let (identity, links) = inspect_path_identity(path, &metadata)?;
    if links != 1 {
        return Err("文件存在硬链接或链接数不可确认".into());
    }
    let len = metadata.len();
    let digest = fingerprint(path, identity, len)?;
    let after = fs::symlink_metadata(path).map_err(|error| io_reason("复查文件", error))?;
    check_regular_metadata(&after)?;
    if inspect_path_identity(path, &after)?.0 != identity || after.len() != len {
        return Err("文件在校验期间发生变化".into());
    }
    Ok(FileProof {
        identity,
        len,
        digest,
    })
}

#[cfg(windows)]
fn pin_verified_file(path: &Path, expected: FileProof) -> Result<File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
    let mut file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(|error| io_reason("锁定新文件", error))?;
    verify_open_file(&mut file, expected)?;
    Ok(file)
}

#[cfg(unix)]
fn pin_directory(path: &Path, expected: FileIdentity) -> Result<File, String> {
    // “/.” 让打开操作本身要求目录。路径复核不能替代对实际持有句柄的检查。
    let file = File::open(path.join(".")).map_err(|error| io_reason("打开更新目录", error))?;
    let metadata = file
        .metadata()
        .map_err(|error| io_reason("读取目录属性", error))?;
    if !metadata.is_dir()
        || inspect_path_identity(path, &metadata)?.0 != expected
        || directory_identity(path)? != expected
    {
        return Err("目录身份发生变化".into());
    }
    Ok(file)
}

#[cfg(unix)]
fn hold_identity(path: &Path, expected: FileIdentity) -> Result<File, String> {
    let file = File::open(path).map_err(|error| io_reason("打开程序文件", error))?;
    if inspect_open_identity(&file)? != (expected, 1) {
        return Err("文件身份发生变化".into());
    }
    Ok(file)
}

#[cfg(unix)]
fn pin_verified_file(path: &Path, expected: FileProof) -> Result<File, String> {
    let held = hold_identity(path, expected.identity)?;
    verify_proof(path, expected)?;
    Ok(held)
}

fn verify_proof(path: &Path, expected: FileProof) -> Result<(), String> {
    let actual = file_proof(path)?;
    if actual != expected {
        return Err("文件校验不一致".into());
    }
    Ok(())
}

fn check_regular_metadata(metadata: &Metadata) -> Result<(), String> {
    if is_link_like(metadata) {
        return Err("文件是链接或重解析点".into());
    }
    if !metadata.is_file() {
        return Err("目标不是普通文件".into());
    }
    Ok(())
}

fn fingerprint(path: &Path, expected: FileIdentity, expected_len: u64) -> Result<[u8; 32], String> {
    let mut file = File::open(path).map_err(|error| io_reason("读取文件", error))?;
    let metadata = file
        .metadata()
        .map_err(|error| io_reason("读取文件属性", error))?;
    check_regular_metadata(&metadata)?;
    let (identity, links) = inspect_open_identity(&file)?;
    if identity != expected || links != 1 {
        return Err("文件身份发生变化".into());
    }
    if metadata.len() != expected_len {
        return Err("文件在校验期间发生变化".into());
    }
    let digest = hash_stream(&mut file)?;
    let after = file
        .metadata()
        .map_err(|error| io_reason("复查文件属性", error))?;
    check_regular_metadata(&after)?;
    let (after_identity, after_links) = inspect_open_identity(&file)?;
    if after_identity != expected || after_links != 1 || after.len() != expected_len {
        return Err("文件在校验期间发生变化".into());
    }
    Ok(digest)
}

fn hash_stream(file: &mut File) -> Result<[u8; 32], String> {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| io_reason("读取文件", error))?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    hash.finish()
        .as_ref()
        .try_into()
        .map_err(|_| "SHA-256 摘要长度错误".to_string())
}

fn directory_identity(path: &Path) -> Result<FileIdentity, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_reason("检查目录", error))?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err("目录不是普通目录".into());
    }
    inspect_path_identity(path, &metadata).map(|(identity, _)| identity)
}

#[cfg(windows)]
fn open_verified_directory_handle(
    path: &Path,
    allow_delete: bool,
    expected: Option<FileIdentity>,
) -> Result<(File, FileIdentity), String> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut access = FILE_READ_ATTRIBUTES.0 | FILE_LIST_DIRECTORY.0;
    if allow_delete {
        access |= DELETE.0;
    }
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| windows_io_reason("打开目录句柄", error))?;
    let file = unsafe { File::from_raw_handle(handle.0) };
    let identity = verify_directory_handle(&file, expected)?;
    Ok((file, identity))
}

#[cfg(windows)]
fn directory_handle_identity(handle: &File) -> Result<FileIdentity, String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    let info = handle_info(HANDLE(handle.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err("路径包含链接或重解析点".into());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return Err("路径包含非目录".into());
    }
    Ok(FileIdentity {
        volume: u64::from(info.dwVolumeSerialNumber),
        index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

#[cfg(windows)]
fn verify_directory_handle(
    handle: &File,
    expected: Option<FileIdentity>,
) -> Result<FileIdentity, String> {
    let identity = directory_handle_identity(handle)?;
    if let Some(expected) = expected {
        if identity != expected {
            return Err("目录身份发生变化".into());
        }
    }
    Ok(identity)
}

fn io_reason(action: &str, error: io::Error) -> String {
    let detail = match error.kind() {
        io::ErrorKind::NotFound => "文件或目录不存在",
        io::ErrorKind::PermissionDenied => "权限不足",
        io::ErrorKind::AlreadyExists => "目标已存在",
        io::ErrorKind::InvalidInput => "路径或输入无效",
        _ => "系统操作失败",
    };
    format!("{action}失败：{detail}")
}

#[cfg(windows)]
fn is_link_like(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link_like(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(windows)]
fn inspect_path_identity(path: &Path, metadata: &Metadata) -> Result<(FileIdentity, u32), String> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, OPEN_EXISTING,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
    if metadata.is_dir() {
        flags |= FILE_FLAG_BACKUP_SEMANTICS;
    }
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map_err(|error| windows_io_reason("打开文件属性", error))?;
    let file = unsafe { File::from_raw_handle(handle.0) };
    let info = handle_info(HANDLE(file.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err("文件是链接或重解析点".into());
    }
    Ok((
        FileIdentity {
            volume: u64::from(info.dwVolumeSerialNumber),
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        },
        info.nNumberOfLinks,
    ))
}

#[cfg(unix)]
fn inspect_path_identity(_path: &Path, metadata: &Metadata) -> Result<(FileIdentity, u32), String> {
    use std::os::unix::fs::MetadataExt;
    let links = u32::try_from(metadata.nlink()).map_err(|_| "链接数不可确认")?;
    Ok((
        FileIdentity {
            volume: metadata.dev(),
            index: metadata.ino(),
        },
        links,
    ))
}

#[cfg(windows)]
fn inspect_open_identity(file: &File) -> Result<(FileIdentity, u32), String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;

    let info = handle_info(HANDLE(file.as_raw_handle()))?;
    Ok((
        FileIdentity {
            volume: u64::from(info.dwVolumeSerialNumber),
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        },
        info.nNumberOfLinks,
    ))
}

#[cfg(windows)]
fn verify_open_file(file: &mut File, expected: FileProof) -> Result<(), String> {
    file.seek(SeekFrom::Start(0))
        .map_err(|error| io_reason("定位文件", error))?;
    let metadata = file
        .metadata()
        .map_err(|error| io_reason("读取文件属性", error))?;
    check_regular_metadata(&metadata)?;
    let (identity, links) = inspect_open_identity(file)?;
    if identity != expected.identity || links != 1 || metadata.len() != expected.len {
        return Err("文件身份发生变化".into());
    }
    let digest = hash_stream(file)?;
    let after = file
        .metadata()
        .map_err(|error| io_reason("复查文件属性", error))?;
    check_regular_metadata(&after)?;
    let (after_identity, after_links) = inspect_open_identity(file)?;
    if after_identity != expected.identity || after_links != 1 || after.len() != expected.len {
        return Err("文件在校验期间发生变化".into());
    }
    if digest != expected.digest {
        return Err("文件校验不一致".into());
    }
    Ok(())
}

#[cfg(windows)]
fn handle_info(
    handle: windows::Win32::Foundation::HANDLE,
) -> Result<windows::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION, String> {
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }
        .map_err(|error| windows_io_reason("读取文件标识", error))?;
    Ok(info)
}

#[cfg(windows)]
fn windows_io_reason(action: &str, error: windows::core::Error) -> String {
    let code = error.code().0 as u32;
    let raw = if code & 0xffff_0000 == 0x8007_0000 {
        code & 0x0000_ffff
    } else {
        code
    };
    io_reason(action, io::Error::from_raw_os_error(raw as i32))
}

#[cfg(unix)]
fn inspect_open_identity(file: &File) -> Result<(FileIdentity, u32), String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file
        .metadata()
        .map_err(|error| io_reason("读取文件属性", error))?;
    let links = u32::try_from(metadata.nlink()).map_err(|_| "链接数不可确认")?;
    Ok((
        FileIdentity {
            volume: metadata.dev(),
            index: metadata.ino(),
        },
        links,
    ))
}

#[cfg(windows)]
fn validate_local_absolute(path: &Path) -> Result<(), BeginError> {
    use std::os::windows::ffi::OsStrExt;

    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.len() < 4 || wide.contains(&0) {
        return Err(invalid("路径必须是本机绝对路径"));
    }
    if !matches!(wide[0], 0x41..=0x5A | 0x61..=0x7A)
        || wide[1] != b':' as u16
        || (wide[2] != b'\\' as u16 && wide[2] != b'/' as u16)
    {
        return Err(invalid("路径必须是本机绝对路径"));
    }
    if wide[3] == b'\\' as u16
        || wide[3] == b'/' as u16
        || wide[wide.len() - 1] == b'\\' as u16
        || wide[wide.len() - 1] == b'/' as u16
    {
        return Err(invalid("路径包含目录穿越或非规范片段"));
    }
    let mut start = 3;
    for (index, &character) in wide.iter().enumerate().skip(3) {
        if character == b'\\' as u16 || character == b'/' as u16 {
            if index == start || !valid_windows_component(&wide[start..index]) {
                return Err(invalid("路径包含目录穿越或非规范片段"));
            }
            start = index + 1;
        }
    }
    if start == wide.len() || !valid_windows_component(&wide[start..]) {
        return Err(invalid("路径包含目录穿越或非规范片段"));
    }
    Ok(())
}

#[cfg(windows)]
fn valid_windows_component(part: &[u16]) -> bool {
    if part.is_empty()
        || matches!(part.last(), Some(&ch) if ch == b'.' as u16 || ch == b' ' as u16)
        || part.iter().any(|&ch| {
            ch == 0 || ch < 0x20 || matches!(ch, 0x3a | 0x3c | 0x3e | 0x22 | 0x7c | 0x3f | 0x2a)
        })
    {
        return false;
    }
    !is_reserved_device_name(part)
}

#[cfg(windows)]
fn is_reserved_device_name(part: &[u16]) -> bool {
    let mut stem_end = part
        .iter()
        .position(|&ch| ch == b'.' as u16)
        .unwrap_or(part.len());
    while stem_end > 0 && matches!(part[stem_end - 1], ch if ch == b'.' as u16 || ch == b' ' as u16)
    {
        stem_end -= 1;
    }
    let stem = &part[..stem_end];
    let eq_ascii = |expected: &[u8]| {
        stem.len() == expected.len()
            && stem
                .iter()
                .zip(expected)
                .all(|(&ch, &byte)| ch < 0x80 && (ch as u8).eq_ignore_ascii_case(&byte))
    };
    eq_ascii(b"CON")
        || eq_ascii(b"PRN")
        || eq_ascii(b"AUX")
        || eq_ascii(b"NUL")
        || eq_ascii(b"CLOCK$")
        || eq_ascii(b"CONIN$")
        || eq_ascii(b"CONOUT$")
        || (stem.len() == 4
            && (stem[..3]
                .iter()
                .zip(b"COM".iter())
                .all(|(&ch, &byte)| ch < 0x80 && (ch as u8).eq_ignore_ascii_case(&byte))
                || stem[..3]
                    .iter()
                    .zip(b"LPT".iter())
                    .all(|(&ch, &byte)| ch < 0x80 && (ch as u8).eq_ignore_ascii_case(&byte)))
            && matches!(stem[3], 0x31..=0x39 | 0x00b9 | 0x00b2 | 0x00b3))
}

#[cfg(unix)]
fn validate_local_absolute(path: &Path) -> Result<(), BeginError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if !bytes.starts_with(b"/") || bytes.starts_with(b"//") || bytes.contains(&0) || bytes == b"/" {
        return Err(invalid("路径必须是本机绝对路径"));
    }
    if bytes[1..]
        .split(|&byte| byte == b'/')
        .any(|part| part.is_empty() || part == b"." || part == b"..")
    {
        return Err(invalid("路径包含目录穿越或非规范片段"));
    }
    Ok(())
}

#[cfg(windows)]
fn move_verified_no_replace<F>(
    from: &Path,
    to: &Path,
    expected: FileProof,
    on_moved: F,
) -> Result<(), String>
where
    F: FnOnce(),
{
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FileRenameInfo, SetFileInformationByHandle, DELETE,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_RENAME_INFO,
        FILE_SHARE_READ, OPEN_EXISTING,
    };

    let from_wide: Vec<u16> = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        CreateFileW(
            PCWSTR(from_wide.as_ptr()),
            FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| windows_io_reason("打开文件", error))?;
    let mut file = unsafe { File::from_raw_handle(handle.0) };
    verify_open_file(&mut file, expected)?;

    let to_wide: Vec<u16> = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let header_size = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let buffer_size = header_size + to_wide.len() * 2;
    let word_size = std::mem::size_of::<u64>();
    let mut storage = vec![0u64; buffer_size.div_ceil(word_size)];
    let buffer = storage.as_mut_ptr().cast::<u8>();
    debug_assert_eq!(
        buffer as usize % std::mem::align_of::<FILE_RENAME_INFO>(),
        0
    );
    let info = buffer.cast::<FILE_RENAME_INFO>();
    unsafe {
        (*info).Anonymous.ReplaceIfExists = false;
        (*info).RootDirectory = HANDLE(std::ptr::null_mut());
        (*info).FileNameLength = ((to_wide.len() - 1) * 2) as u32;
        std::ptr::copy_nonoverlapping(
            to_wide.as_ptr(),
            (*info).FileName.as_mut_ptr(),
            to_wide.len(),
        );
    }
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileRenameInfo,
            buffer.cast::<c_void>(),
            buffer_size as u32,
        )
    }
    .map_err(|error| windows_io_reason("移动文件", error))?;
    on_moved();
    let forced_failure = run_after_move_hook(from, to);
    let verification = if forced_failure {
        Err("文件校验不一致".into())
    } else {
        verify_open_file(&mut file, expected)
    };
    drop(file);
    if verification.is_err() {
        run_after_move_failure_hook(to);
    }
    verification
}

#[cfg(not(windows))]
fn move_verified_no_replace<F>(
    from: &Path,
    to: &Path,
    expected: FileProof,
    on_moved: F,
) -> Result<(), String>
where
    F: FnOnce(),
{
    verify_proof(from, expected)?;
    move_no_replace(from, to).map_err(|error| io_reason("移动文件", error))?;
    on_moved();
    let forced_failure = run_after_move_hook(from, to);
    let verification = if forced_failure {
        Err("文件校验不一致".into())
    } else {
        verify_proof(to, expected)
    };
    if verification.is_err() {
        run_after_move_failure_hook(to);
    }
    verification
}

#[cfg(windows)]
fn remove_verified_file(path: &Path, expected: FileProof) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FileDispositionInfoEx, SetFileInformationByHandle, DELETE,
        FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_INFO_EX, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ, OPEN_EXISTING,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| windows_io_reason("打开旧备份文件", error))?;
    let mut file = unsafe { File::from_raw_handle(handle.0) };
    verify_open_file(&mut file, expected)?;
    run_before_delete_hook(path);
    let mut disposition = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE,
    };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfoEx,
            &mut disposition as *mut _ as *const c_void,
            std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    }
    .map_err(|error| windows_io_reason("清理旧文件", error))?;
    drop(file);
    Ok(())
}

// Unix 不能按已打开的句柄删除。先以不覆盖方式移到同目录的随机名称，
// 再复核实际移入的对象。即使原名被抢占，恢复也不能覆盖同名新文件。
#[cfg(unix)]
fn remove_quarantined(
    path: &Path,
    parent_id: FileIdentity,
    verify: impl Fn(&Path) -> Result<(), String>,
    remove: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<(), String> {
    let parent = path.parent().ok_or("缺少备份父目录")?;
    let name = path.file_name().ok_or("缺少备份名称")?;
    let _parent_pin = pin_directory(parent, parent_id)?;
    #[cfg(target_os = "linux")]
    let anchor = {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", _parent_pin.as_raw_fd()))
    };
    #[cfg(not(target_os = "linux"))]
    let anchor = parent.to_path_buf();
    let source = anchor.join(name);
    let mut random = [0; 16];
    getrandom::getrandom(&mut random).map_err(|_| "无法生成清理临时名称")?;
    let target = anchor.join(format!(
        ".um2api-clean-{:032x}",
        u128::from_le_bytes(random)
    ));
    run_before_delete_hook(path);
    if checked_root_identity(parent)? != parent_id {
        return Err("备份父目录身份发生变化，已保留".into());
    }
    move_no_replace(&source, &target).map_err(|error| io_reason("隔离待清理的备份", error))?;
    let result = verify(&target)
        .and_then(|()| remove(&target).map_err(|error| io_reason("清理已核实的备份", error)));
    if result.is_err() && move_no_replace(&target, &source).is_err() {
        return Err("无法安全恢复原名，已保留 .um2api-clean- 开头的隔离项".into());
    }
    result
}

#[cfg(target_os = "linux")]
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::{c_char, c_int, CString};
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn renameat2(
            olddirfd: c_int,
            oldpath: *const c_char,
            newdirfd: c_int,
            newpath: *const c_char,
            flags: u32,
        ) -> c_int;
    }
    const AT_FDCWD: c_int = -100;
    const RENAME_NOREPLACE: u32 = 1;
    let from = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let to = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let result = unsafe {
        renameat2(
            AT_FDCWD,
            from.as_ptr(),
            AT_FDCWD,
            to.as_ptr(),
            RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::{c_char, c_int, CString};
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> c_int;
    }
    const RENAME_EXCL: u32 = 0x0000_0004;
    let from = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let to = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let result = unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    match fs::symlink_metadata(to) {
        Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::hard_link(from, to)?;
    if let Err(error) = fs::remove_file(from) {
        let _ = fs::remove_file(to);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod payload_digest_tests {
    #[test]
    fn payload_fingerprint_uses_the_same_sha256_as_the_signed_manifest() {
        use std::io::{Seek, Write};
        let mut file = tempfile::tempfile().unwrap();
        let block = [0xa5u8; 65_537];
        file.write_all(&block).unwrap();
        file.rewind().unwrap();
        let result = super::hash_stream(&mut file).unwrap();
        assert_eq!(
            result.as_slice(),
            ring::digest::digest(&ring::digest::SHA256, &block).as_ref()
        );
    }
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;

    #[test]
    fn child_disconnect_during_commit_preserves_the_old_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("Original");
        let staged = tmp.path().join("Staged");
        for (dir, tag) in [(&original, "old"), (&staged, "new")] {
            fs::create_dir(dir).unwrap();
            for name in PAYLOAD_FILES {
                fs::write(dir.join(name), format!("{tag} {name}")).unwrap();
            }
            fs::write(dir.join(PORTABLE_FLAG), b"").unwrap();
        }
        let mut swap = begin(&original, &staged, || false).unwrap();
        let mut sent = false;
        let result = swap.commit_after(|| {
            sent = true;
            Err("relaunch pipe closed".to_string())
        });
        assert!(sent);
        assert!(matches!(result, CommitOutcome::StateChanged(_)));
        drop(swap);
        for name in PAYLOAD_FILES {
            assert_eq!(
                fs::read_to_string(original.join(name)).unwrap(),
                format!("old {name}")
            );
            assert_eq!(
                fs::read_to_string(staged.join(name)).unwrap(),
                format!("new {name}")
            );
        }
        assert_eq!(fs::read_dir(&original).unwrap().count(), 5);
    }
}
