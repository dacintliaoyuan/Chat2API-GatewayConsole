//! 更新偏好与检查时间策略。
//!
//! 偏好独立保存在调用方传入的 `desktop.json` 同目录下的 `updates.json`，不修改
//! 旧配置，也不进入配置导入。所有时间判断都由调用方显式传入 Unix 秒，本模块不
//! 读取系统时钟、不访问网络、不启动 UI。
//!
//! 读取结果区分缺失、损坏和不可读。损坏或不可读时，调用方不得发起自动检查，
//! 也不得用默认值覆盖原文件；用户显式触发的手动检查始终允许。只有明确保存时才
//! 创建目录，文件大小有上限，并通过同目录临时文件原子替换。文件与父路径使用
//! 无跟随句柄和身份复核，拒绝符号链接、重解析点及并发替换。

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde_json::{json, Map, Value};

static PREFERENCES_IO_LOCK: Mutex<()> = Mutex::new(());

fn lock_preferences_io() -> MutexGuard<'static, ()> {
    PREFERENCES_IO_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum TestStage {
    AfterParentBeforeFileOpen,
    BeforeTemp,
    BeforePersist,
}

#[cfg(test)]
thread_local! {
    static TEST_HOOK: std::cell::RefCell<Option<(TestStage, Box<dyn FnOnce()>)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
struct TestHookGuard;

#[cfg(test)]
impl Drop for TestHookGuard {
    fn drop(&mut self) {
        TEST_HOOK.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

#[cfg(test)]
fn install_test_hook(stage: TestStage, hook: impl FnOnce() + 'static) -> TestHookGuard {
    TEST_HOOK.with(|slot| {
        *slot.borrow_mut() = Some((stage, Box::new(hook)));
    });
    TestHookGuard
}

#[cfg(test)]
fn run_test_hook(stage: TestStage) {
    let hook = TEST_HOOK.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.take() {
            Some((expected, hook)) if expected == stage => Some(hook),
            Some(other) => {
                *slot = Some(other);
                None
            }
            None => None,
        }
    });
    if let Some(hook) = hook {
        hook();
    }
}

pub const UPDATE_PREFERENCES_FILE: &str = "updates.json";
pub const UPDATE_PREFERENCES_VERSION: i64 = 1;
pub const AUTO_CHECK_INTERVAL_SECONDS: i64 = 24 * 60 * 60;
pub const REMINDER_DEFER_SECONDS: i64 = 24 * 60 * 60;
pub const MAX_PREFERENCES_BYTES: u64 = 4096;
pub const MAX_VERSION_LENGTH: usize = 64;

/// 更新频道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateChannel {
    Stable,
    Preview,
}

impl UpdateChannel {
    pub fn key(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Preview => "preview",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "stable" => Some(Self::Stable),
            "preview" => Some(Self::Preview),
            _ => None,
        }
    }

    /// 稳定版首次默认 `Stable`；忽略构建元数据后，预发行段以 `preview.N` 或
    /// `rc.N` 开头的版本默认 `Preview`。
    pub fn default_for_version(version: &str) -> Self {
        if has_numbered_prerelease(version) {
            Self::Preview
        } else {
            Self::Stable
        }
    }
}

/// 独立于 `desktop.json` 的更新偏好。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePreferences {
    channel: UpdateChannel,
    auto_check: bool,
    last_auto_check_at: Option<i64>,
    deferred_version: Option<String>,
    deferred_at: Option<i64>,
    deferred_until: Option<i64>,
}

impl UpdatePreferences {
    /// 首次加载时按当前版本给出初始频道；调用方在用户确认或首次加载后显式保存。
    pub fn initial_for_version(installed_version: &str) -> Self {
        Self {
            channel: UpdateChannel::default_for_version(installed_version),
            auto_check: true,
            last_auto_check_at: None,
            deferred_version: None,
            deferred_at: None,
            deferred_until: None,
        }
    }

    pub fn channel(&self) -> UpdateChannel {
        self.channel
    }

    pub fn auto_check_enabled(&self) -> bool {
        self.auto_check
    }

    pub fn last_auto_check_at(&self) -> Option<i64> {
        self.last_auto_check_at
    }

    pub fn deferred_version(&self) -> Option<&str> {
        self.deferred_version.as_deref()
    }

    pub fn deferred_until(&self) -> Option<i64> {
        self.deferred_until
    }

    pub fn select_channel(&mut self, channel: UpdateChannel) {
        self.channel = channel;
    }

    pub fn set_auto_check(&mut self, enabled: bool) {
        self.auto_check = enabled;
    }

    /// 记录一次自动检查尝试。
    ///
    /// 无论检查成功还是失败，调用方都应记录本次尝试，否则失败后会立即紧密重试。
    /// 时钟回拨后再次记录会以当前时间为新的锚点，避免永久锁住。
    pub fn record_automatic_check_attempt(&mut self, now_unix: i64) {
        self.last_auto_check_at = Some(now_unix);
    }

    /// 按版本推迟自动提醒 24 小时；只影响同一个版本。
    pub fn defer_version(&mut self, version: &str, now_unix: i64) -> Result<(), String> {
        validate_version(version)?;
        let until = now_unix
            .checked_add(REMINDER_DEFER_SECONDS)
            .ok_or_else(|| "更新提醒推迟时间超出范围".to_string())?;
        self.deferred_version = Some(version.to_string());
        self.deferred_at = Some(now_unix);
        self.deferred_until = Some(until);
        Ok(())
    }

    /// 判断自动提醒是否应展示该版本。
    ///
    /// 只推迟相同版本；其他版本不受影响。时钟回拨到推迟时间之前时，旧推迟失效，
    /// 不会把提醒永久锁住。手动检查由调用方忽略此判断。
    pub fn should_show_update(&self, version: &str, now_unix: i64) -> bool {
        match (
            self.deferred_version.as_deref(),
            self.deferred_at,
            self.deferred_until,
        ) {
            (Some(deferred), Some(at), Some(until)) if deferred == version => {
                !(now_unix >= at && now_unix < until)
            }
            _ => true,
        }
    }
}

/// 读取独立更新偏好文件的结果。
///
/// `Missing` 是合法首次打开，包含按当前版本推导的初始偏好，但不会写盘。
/// `Corrupt` 与 `Unreadable` 都必须阻止自动联网，且不得用默认值覆盖原文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatePreferencesLoad {
    Missing(UpdatePreferences),
    Loaded(UpdatePreferences),
    Corrupt(String),
    Unreadable(String),
}

/// 检查触发方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckTrigger {
    Automatic,
    Manual,
}

/// 是否允许发起更新检查。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckDecision {
    Allowed,
    Disabled,
    TooSoon { next_allowed_at: i64 },
    PreferencesCorrupt(String),
    PreferencesUnreadable(String),
}

/// 返回与调用方传入的 `desktop.json` 同目录的 `updates.json` 路径。
///
/// 路径没有可用父目录时返回错误，不触碰文件系统。
pub fn preferences_path(desktop_config_path: &Path) -> Result<PathBuf, String> {
    desktop_config_path
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "配置路径缺少文件名".to_string())?;
    let parent = desktop_config_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| "配置路径没有可用的父目录".to_string())?;
    Ok(parent.join(UPDATE_PREFERENCES_FILE))
}

/// 读取本实例的独立更新偏好。
///
/// 缺失时不创建目录、不写文件，返回按 `installed_version` 推导的初始频道。
/// 已保存的偏好会保留用户所选频道，不因版本升级而重置。损坏和不可读分别返回
/// 不同结果，调用方不得对这两种失败发起自动检查。
pub fn load_for_config(
    desktop_config_path: &Path,
    installed_version: &str,
) -> UpdatePreferencesLoad {
    let _lock = lock_preferences_io();
    let path = match preferences_path(desktop_config_path) {
        Ok(path) => path,
        Err(reason) => return UpdatePreferencesLoad::Unreadable(reason),
    };
    let path = match absolute_path(&path) {
        Ok(path) => path,
        Err(reason) => return UpdatePreferencesLoad::Unreadable(reason),
    };
    let Some(parent) = path.parent() else {
        return UpdatePreferencesLoad::Unreadable("更新偏好路径没有父目录".to_string());
    };
    let parent_snapshot = match prepare_parent(parent, false) {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => {
            return UpdatePreferencesLoad::Missing(UpdatePreferences::initial_for_version(
                installed_version,
            ));
        }
        Err(reason) => return UpdatePreferencesLoad::Unreadable(reason),
    };
    match read_preferences_file(&path, &parent_snapshot) {
        Ok(Some(existing)) => UpdatePreferencesLoad::Loaded(existing.preferences),
        Ok(None) => UpdatePreferencesLoad::Missing(UpdatePreferences::initial_for_version(
            installed_version,
        )),
        Err(ReadFailure::Corrupt(reason)) => UpdatePreferencesLoad::Corrupt(reason),
        Err(ReadFailure::Unreadable(reason)) => UpdatePreferencesLoad::Unreadable(reason),
    }
}

/// 显式保存本实例的独立更新偏好。
///
/// 这是唯一会创建缺失父目录的入口。已有文件损坏或不可读时拒绝覆盖；已有有效文件
/// 通过同目录临时文件原子替换。序列化后大小受 [`MAX_PREFERENCES_BYTES`] 限制。
/// 父路径或目标文件为符号链接、重解析点或被并发替换时拒绝写入。
pub fn save_for_config(
    desktop_config_path: &Path,
    preferences: &UpdatePreferences,
) -> Result<(), String> {
    let _lock = lock_preferences_io();
    let path = preferences_path(desktop_config_path)?;
    let text = serialize_preferences(preferences)?;
    let path = absolute_path(&path)?;
    let parent = path
        .parent()
        .ok_or_else(|| "更新偏好路径没有父目录".to_string())?;
    let parent_snapshot = prepare_parent(parent, true)?
        .ok_or_else(|| "创建更新偏好目录失败：路径不存在".to_string())?;

    let original = match read_preferences_file(&path, &parent_snapshot) {
        Ok(Some(existing)) => OriginalPreferences::Existing(existing.identity),
        Ok(None) => OriginalPreferences::Missing,
        Err(ReadFailure::Corrupt(reason)) => {
            return Err(format!("更新偏好文件损坏，未覆盖原文件：{reason}"));
        }
        Err(ReadFailure::Unreadable(reason)) => {
            return Err(format!("更新偏好文件不可读，未覆盖原文件：{reason}"));
        }
    };

    #[cfg(test)]
    run_test_hook(TestStage::BeforeTemp);

    let _before_temp_parent_handles = verify_parent(&parent_snapshot)
        .map_err(|reason| format!("更新偏好目录发生变化，未覆盖原文件：{reason}"))?;
    verify_original(&path, &parent_snapshot, original)?;

    let mut temp = tempfile::Builder::new()
        .prefix(".updates-")
        .tempfile_in(parent)
        .map_err(|error| format!("创建更新偏好临时文件失败：{error}"))?;
    writeln!(temp, "{text}")
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|error| format!("写入更新偏好临时文件失败：{error}"))?;
    let temp_identity = platform::file_identity(temp.as_file()).map_err(|failure| {
        format!(
            "检查更新偏好临时文件失败：{}",
            describe_open_failure(failure)
        )
    })?;
    #[cfg(test)]
    run_test_hook(TestStage::BeforePersist);

    verify_temp_file(&temp, temp_identity)?;
    let _persist_parent_handles = verify_parent(&parent_snapshot)
        .map_err(|reason| format!("更新偏好目录发生变化，未覆盖原文件：{reason}"))?;
    verify_original(&path, &parent_snapshot, original)?;
    let _final_parent_handles = verify_parent(&parent_snapshot)
        .map_err(|reason| format!("更新偏好目录发生变化，未覆盖原文件：{reason}"))?;
    let persisted = temp
        .persist(&path)
        .map_err(|error| format!("替换更新偏好文件失败：{}", error.error))?;
    let persisted_identity = platform::file_identity(&persisted)
        .map_err(|failure| format!("校验更新偏好文件失败：{}", describe_open_failure(failure)))?;
    if persisted_identity != temp_identity {
        return Err("更新偏好文件保存后身份不一致，拒绝继续".to_string());
    }
    drop(persisted);
    verify_parent(&parent_snapshot).map_err(|reason| format!("更新偏好目录发生变化：{reason}"))?;
    match open_regular_no_follow(&path, false) {
        Ok(opened) if opened.identity == temp_identity => Ok(()),
        Ok(_) => Err("更新偏好文件保存后身份不一致，拒绝继续".to_string()),
        Err(failure) => Err(format!(
            "更新偏好文件保存后校验失败：{}",
            describe_open_failure(failure)
        )),
    }
}

/// 按触发方式决定是否允许联网检查。
///
/// 自动检查在偏好损坏或不可读时返回阻止结果；未设置自动检查时默认允许，且每
/// 24 小时最多一次。时钟回拨时允许检查，避免永久锁住。手动检查始终允许，
/// 忽略自动开关、间隔、损坏状态和按版本推迟。
pub fn decide_check(
    load: &UpdatePreferencesLoad,
    trigger: CheckTrigger,
    now_unix: i64,
) -> CheckDecision {
    if trigger == CheckTrigger::Manual {
        return CheckDecision::Allowed;
    }
    let preferences = match load {
        UpdatePreferencesLoad::Missing(preferences)
        | UpdatePreferencesLoad::Loaded(preferences) => preferences,
        UpdatePreferencesLoad::Corrupt(reason) => {
            return CheckDecision::PreferencesCorrupt(reason.clone());
        }
        UpdatePreferencesLoad::Unreadable(reason) => {
            return CheckDecision::PreferencesUnreadable(reason.clone());
        }
    };
    if !preferences.auto_check {
        return CheckDecision::Disabled;
    }
    if let Some(last) = preferences.last_auto_check_at {
        if now_unix >= last && now_unix.saturating_sub(last) < AUTO_CHECK_INTERVAL_SECONDS {
            return CheckDecision::TooSoon {
                next_allowed_at: last.saturating_add(AUTO_CHECK_INTERVAL_SECONDS),
            };
        }
    }
    CheckDecision::Allowed
}

/// 按触发方式决定是否展示某版本的更新提醒。
///
/// 手动检查始终展示并忽略按版本推迟；自动提醒在偏好损坏或不可读时不展示，并
/// 遵守同版本 24 小时推迟与其他版本不受影响的时间策略。
pub fn should_show_update_reminder(
    load: &UpdatePreferencesLoad,
    version: &str,
    trigger: CheckTrigger,
    now_unix: i64,
) -> bool {
    if trigger == CheckTrigger::Manual {
        return true;
    }
    match load {
        UpdatePreferencesLoad::Missing(preferences)
        | UpdatePreferencesLoad::Loaded(preferences) => {
            preferences.should_show_update(version, now_unix)
        }
        UpdatePreferencesLoad::Corrupt(_) | UpdatePreferencesLoad::Unreadable(_) => false,
    }
}

enum ReadFailure {
    Corrupt(String),
    Unreadable(String),
}

struct ExistingPreferences {
    preferences: UpdatePreferences,
    identity: FileIdentity,
}

#[derive(Clone, Copy)]
enum OriginalPreferences {
    Missing,
    Existing(FileIdentity),
}

struct OpenedHandle {
    file: File,
    identity: FileIdentity,
    len: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    volume_serial: u32,
    #[cfg(windows)]
    file_index: u64,
}

struct ParentEntry {
    path: PathBuf,
    identity: FileIdentity,
}

struct ParentSnapshot {
    entries: Vec<ParentEntry>,
    _handles: Vec<File>,
}

enum HandleOpenError {
    NotFound,
    LinkOrReparse,
    NotRegularFile,
    NotDirectory,
    Io(io::Error),
}

fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|current| current.join(path))
            .map_err(|error| format!("解析更新偏好路径失败：{error}"))
    }
}

fn ancestor_paths(path: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = path
        .ancestors()
        .filter(|ancestor| !ancestor.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .collect();
    paths.reverse();
    paths
}

fn prepare_parent(parent: &Path, create: bool) -> Result<Option<ParentSnapshot>, String> {
    let mut entries = Vec::new();
    let mut handles = Vec::new();
    for path in ancestor_paths(parent) {
        let opened = match open_directory_no_follow(&path) {
            Ok(opened) => opened,
            Err(HandleOpenError::NotFound) if !create => return Ok(None),
            Err(HandleOpenError::NotFound) => {
                create_directory(&path).map_err(|failure| {
                    format!("创建更新偏好目录失败：{}", describe_open_failure(failure))
                })?;
                open_directory_no_follow(&path).map_err(|failure| {
                    format!("检查更新偏好目录失败：{}", describe_open_failure(failure))
                })?
            }
            Err(failure) => {
                return Err(format!(
                    "检查更新偏好目录失败：{}",
                    describe_open_failure(failure)
                ));
            }
        };
        entries.push(ParentEntry {
            path,
            identity: opened.identity,
        });
        handles.push(opened.file);
    }
    let snapshot = ParentSnapshot {
        entries,
        _handles: handles,
    };
    verify_parent(&snapshot)?;
    Ok(Some(snapshot))
}

fn verify_parent(snapshot: &ParentSnapshot) -> Result<Vec<File>, String> {
    let mut handles = Vec::with_capacity(snapshot.entries.len());
    for entry in &snapshot.entries {
        let opened = open_directory_no_follow(&entry.path).map_err(|failure| match failure {
            HandleOpenError::NotFound => "更新偏好目录已不存在".to_string(),
            HandleOpenError::LinkOrReparse => "更新偏好目录包含符号链接或重解析点".to_string(),
            HandleOpenError::NotDirectory | HandleOpenError::NotRegularFile => {
                "更新偏好目录的上级不是目录".to_string()
            }
            HandleOpenError::Io(error) => format!("检查更新偏好目录失败：{error}"),
        })?;
        if opened.identity != entry.identity {
            return Err("更新偏好目录身份已变化".to_string());
        }
        handles.push(opened.file);
    }
    Ok(handles)
}

fn read_preferences_file(
    path: &Path,
    parent_snapshot: &ParentSnapshot,
) -> Result<Option<ExistingPreferences>, ReadFailure> {
    #[cfg(test)]
    run_test_hook(TestStage::AfterParentBeforeFileOpen);

    let opened = match open_regular_no_follow(path, false) {
        Ok(opened) => opened,
        Err(HandleOpenError::NotFound) => {
            verify_parent(parent_snapshot).map_err(ReadFailure::Unreadable)?;
            return Ok(None);
        }
        Err(HandleOpenError::LinkOrReparse) => {
            return Err(ReadFailure::Unreadable(
                "更新偏好路径是符号链接或重解析点，拒绝访问".to_string(),
            ));
        }
        Err(HandleOpenError::NotRegularFile | HandleOpenError::NotDirectory) => {
            return Err(ReadFailure::Unreadable(
                "更新偏好路径不是普通文件，拒绝访问".to_string(),
            ));
        }
        Err(HandleOpenError::Io(error)) => {
            return Err(ReadFailure::Unreadable(format!(
                "读取更新偏好失败：{error}"
            )));
        }
    };
    verify_parent(parent_snapshot).map_err(ReadFailure::Unreadable)?;
    if opened.len > MAX_PREFERENCES_BYTES {
        return Err(ReadFailure::Corrupt(format!(
            "更新偏好文件超过 {MAX_PREFERENCES_BYTES} 字节上限"
        )));
    }

    let OpenedHandle {
        file,
        identity,
        len,
    } = opened;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(MAX_PREFERENCES_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| ReadFailure::Unreadable(format!("读取更新偏好失败：{error}")))?;
    verify_file_path_identity(path, identity)?;
    verify_parent(parent_snapshot).map_err(ReadFailure::Unreadable)?;
    if bytes.len() as u64 > MAX_PREFERENCES_BYTES {
        return Err(ReadFailure::Corrupt(format!(
            "更新偏好文件超过 {MAX_PREFERENCES_BYTES} 字节上限"
        )));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| ReadFailure::Corrupt("更新偏好文件不是有效 UTF-8".to_string()))?;
    let preferences = parse_preferences(&text).map_err(ReadFailure::Corrupt)?;
    Ok(Some(ExistingPreferences {
        preferences,
        identity,
    }))
}

fn verify_file_path_identity(path: &Path, expected: FileIdentity) -> Result<(), ReadFailure> {
    match open_regular_no_follow(path, false) {
        Ok(opened) if opened.identity == expected => Ok(()),
        Ok(_) => Err(ReadFailure::Unreadable(
            "更新偏好文件在读取期间被替换".to_string(),
        )),
        Err(HandleOpenError::NotFound) => Err(ReadFailure::Unreadable(
            "更新偏好文件在读取期间被移除".to_string(),
        )),
        Err(HandleOpenError::LinkOrReparse) => Err(ReadFailure::Unreadable(
            "更新偏好路径是符号链接或重解析点，拒绝访问".to_string(),
        )),
        Err(HandleOpenError::NotRegularFile | HandleOpenError::NotDirectory) => Err(
            ReadFailure::Unreadable("更新偏好路径不是普通文件，拒绝访问".to_string()),
        ),
        Err(HandleOpenError::Io(error)) => Err(ReadFailure::Unreadable(format!(
            "读取更新偏好失败：{error}"
        ))),
    }
}

fn verify_original(
    path: &Path,
    parent_snapshot: &ParentSnapshot,
    original: OriginalPreferences,
) -> Result<(), String> {
    match read_preferences_file(path, parent_snapshot) {
        Ok(None) => match original {
            OriginalPreferences::Missing => Ok(()),
            OriginalPreferences::Existing(_) => {
                Err("更新偏好文件发生冲突：原文件已被移除，未覆盖陌生文件".to_string())
            }
        },
        Ok(Some(existing)) => match original {
            OriginalPreferences::Missing => {
                Err("更新偏好文件发生冲突：路径上出现陌生文件，未覆盖陌生文件".to_string())
            }
            OriginalPreferences::Existing(identity) if identity == existing.identity => Ok(()),
            OriginalPreferences::Existing(_) => {
                Err("更新偏好文件发生冲突：原文件已被替换，未覆盖陌生文件".to_string())
            }
        },
        Err(ReadFailure::Corrupt(reason)) => {
            Err(format!("更新偏好文件损坏，未覆盖原文件：{reason}"))
        }
        Err(ReadFailure::Unreadable(reason)) => {
            Err(format!("更新偏好文件不可读，未覆盖原文件：{reason}"))
        }
    }
}

fn verify_temp_file(temp: &tempfile::NamedTempFile, expected: FileIdentity) -> Result<(), String> {
    let actual = platform::file_identity(temp.as_file()).map_err(|failure| {
        format!(
            "检查更新偏好临时文件失败：{}",
            describe_open_failure(failure)
        )
    })?;
    if actual != expected {
        return Err("更新偏好临时文件身份发生变化，未覆盖原文件".to_string());
    }
    let opened = open_regular_no_follow(temp.path(), true).map_err(|failure| {
        format!(
            "检查更新偏好临时文件失败：{}",
            describe_open_failure(failure)
        )
    })?;
    if opened.identity != expected {
        return Err("更新偏好临时文件已被替换，未覆盖原文件".to_string());
    }
    Ok(())
}

fn describe_open_failure(failure: HandleOpenError) -> String {
    match failure {
        HandleOpenError::NotFound => "路径不存在".to_string(),
        HandleOpenError::LinkOrReparse => "路径是符号链接或重解析点，拒绝访问".to_string(),
        HandleOpenError::NotRegularFile => "路径不是普通文件，拒绝访问".to_string(),
        HandleOpenError::NotDirectory => "路径的上级不是目录，拒绝访问".to_string(),
        HandleOpenError::Io(error) => format!("访问失败：{error}"),
    }
}

fn open_regular_no_follow(path: &Path, share_write: bool) -> Result<OpenedHandle, HandleOpenError> {
    platform::open_handle(path, false, share_write)
}

fn open_directory_no_follow(path: &Path) -> Result<OpenedHandle, HandleOpenError> {
    platform::open_handle(path, true, true)
}

fn create_directory(path: &Path) -> Result<(), HandleOpenError> {
    platform::create_directory(path)
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "solaris",
        target_os = "illumos"
    ))]
    const O_NOFOLLOW: i32 = 0x20000;
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "visionos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    const O_NOFOLLOW: i32 = 0x0100;
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "visionos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    compile_error!("当前 Unix 目标缺少 O_NOFOLLOW 常量");

    fn identity(metadata: &fs::Metadata) -> FileIdentity {
        FileIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }

    pub(super) fn file_identity(file: &File) -> Result<FileIdentity, HandleOpenError> {
        let metadata = file.metadata().map_err(HandleOpenError::Io)?;
        if metadata.file_type().is_symlink() {
            return Err(HandleOpenError::LinkOrReparse);
        }
        Ok(identity(&metadata))
    }

    pub(super) fn open_handle(
        path: &Path,
        directory: bool,
        _share_write: bool,
    ) -> Result<OpenedHandle, HandleOpenError> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW)
            .open(path)
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => HandleOpenError::NotFound,
                _ => HandleOpenError::Io(error),
            })?;
        let metadata = file.metadata().map_err(HandleOpenError::Io)?;
        if metadata.file_type().is_symlink() {
            return Err(HandleOpenError::LinkOrReparse);
        }
        if directory && !metadata.is_dir() {
            return Err(HandleOpenError::NotDirectory);
        }
        if !directory && !metadata.is_file() {
            return Err(HandleOpenError::NotRegularFile);
        }
        Ok(OpenedHandle {
            identity: identity(&metadata),
            len: metadata.len(),
            file,
        })
    }

    pub(super) fn create_directory(path: &Path) -> Result<(), HandleOpenError> {
        match fs::create_dir(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(HandleOpenError::NotFound),
            Err(error) => Err(HandleOpenError::Io(error)),
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, FileAttributeTagInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx, GetFileType, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
        OPEN_EXISTING,
    };

    struct HandleInfo {
        identity: FileIdentity,
        len: u64,
        is_directory: bool,
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn windows_io_error(error: windows::core::Error) -> io::Error {
        let code = error.code().0 as u32;
        let win32 = if code & 0xFFFF_0000 == 0x8007_0000 {
            code & 0x0000_FFFF
        } else {
            code
        };
        io::Error::from_raw_os_error(win32 as i32)
    }

    fn inspect_handle(file: &File) -> Result<HandleInfo, HandleOpenError> {
        let handle = HANDLE(file.as_raw_handle());
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(handle, &mut info) }
            .map_err(|error| HandleOpenError::Io(windows_io_error(error)))?;
        let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
        unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileAttributeTagInfo,
                &mut tag as *mut FILE_ATTRIBUTE_TAG_INFO as *mut c_void,
                size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        }
        .map_err(|error| HandleOpenError::Io(windows_io_error(error)))?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || tag.ReparseTag != 0
        {
            return Err(HandleOpenError::LinkOrReparse);
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DEVICE.0 != 0
            || unsafe { GetFileType(handle) } != FILE_TYPE_DISK
        {
            return Err(HandleOpenError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "不是本地磁盘文件",
            )));
        }
        Ok(HandleInfo {
            identity: FileIdentity {
                volume_serial: info.dwVolumeSerialNumber,
                file_index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            },
            len: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
            is_directory: info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        })
    }

    pub(super) fn file_identity(file: &File) -> Result<FileIdentity, HandleOpenError> {
        inspect_handle(file).map(|info| info.identity)
    }

    pub(super) fn open_handle(
        path: &Path,
        directory: bool,
        share_write: bool,
    ) -> Result<OpenedHandle, HandleOpenError> {
        let wide = wide(path);
        let access = if directory {
            FILE_READ_ATTRIBUTES
        } else {
            FILE_READ_DATA | FILE_READ_ATTRIBUTES
        };
        let share = if share_write {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        } else {
            FILE_SHARE_READ
        };
        let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
        if directory {
            flags |= FILE_FLAG_BACKUP_SEMANTICS;
        }
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                access.0,
                share,
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
        }
        .map_err(|error| {
            let error = windows_io_error(error);
            if error.kind() == io::ErrorKind::NotFound {
                HandleOpenError::NotFound
            } else {
                HandleOpenError::Io(error)
            }
        })?;
        let file = unsafe { File::from_raw_handle(handle.0) };
        let info = inspect_handle(&file)?;
        if directory && !info.is_directory {
            return Err(HandleOpenError::NotDirectory);
        }
        if !directory && info.is_directory {
            return Err(HandleOpenError::NotRegularFile);
        }
        Ok(OpenedHandle {
            file,
            identity: info.identity,
            len: info.len,
        })
    }

    pub(super) fn create_directory(path: &Path) -> Result<(), HandleOpenError> {
        let wide = wide(path);
        match unsafe { CreateDirectoryW(PCWSTR(wide.as_ptr()), None) } {
            Ok(()) => Ok(()),
            Err(error) => {
                let error = windows_io_error(error);
                match error.kind() {
                    io::ErrorKind::AlreadyExists => Ok(()),
                    io::ErrorKind::NotFound => Err(HandleOpenError::NotFound),
                    _ => Err(HandleOpenError::Io(error)),
                }
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::*;

    fn unsupported() -> HandleOpenError {
        HandleOpenError::Io(io::Error::new(
            io::ErrorKind::Unsupported,
            "当前平台不支持安全文件身份检查",
        ))
    }

    pub(super) fn file_identity(_file: &File) -> Result<FileIdentity, HandleOpenError> {
        Err(unsupported())
    }

    pub(super) fn open_handle(
        _path: &Path,
        _directory: bool,
        _share_write: bool,
    ) -> Result<OpenedHandle, HandleOpenError> {
        Err(unsupported())
    }

    pub(super) fn create_directory(_path: &Path) -> Result<(), HandleOpenError> {
        Err(unsupported())
    }
}

fn parse_preferences(text: &str) -> Result<UpdatePreferences, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("更新偏好不是有效 JSON：{error}"))?;
    let body = value
        .as_object()
        .ok_or_else(|| "更新偏好不是 JSON 对象".to_string())?;
    let version = body
        .get("version")
        .and_then(Value::as_i64)
        .ok_or_else(|| "更新偏好缺少 version".to_string())?;
    if version != UPDATE_PREFERENCES_VERSION {
        return Err(format!(
            "更新偏好版本不受支持：{version}（需要 {UPDATE_PREFERENCES_VERSION}）"
        ));
    }
    let channel_text = body
        .get("channel")
        .and_then(Value::as_str)
        .ok_or_else(|| "更新偏好缺少 channel".to_string())?;
    let channel =
        UpdateChannel::parse(channel_text).ok_or_else(|| "更新偏好 channel 无效".to_string())?;
    let auto_check = match body.get("auto_check") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err("更新偏好 auto_check 必须为布尔值".to_string()),
    };
    let last_auto_check_at = optional_i64(body, "last_auto_check_at")?;
    let deferred_version = match body.get("deferred_version") {
        None | Some(Value::Null) => None,
        Some(Value::String(version)) => Some(version.clone()),
        Some(_) => {
            return Err("更新偏好 deferred_version 必须为字符串".to_string());
        }
    };
    let deferred_at = optional_i64(body, "deferred_at")?;
    let deferred_until = optional_i64(body, "deferred_until")?;
    let preferences = UpdatePreferences {
        channel,
        auto_check,
        last_auto_check_at,
        deferred_version,
        deferred_at,
        deferred_until,
    };
    validate_preferences(&preferences)?;
    Ok(preferences)
}

fn optional_i64(body: &Map<String, Value>, key: &str) -> Result<Option<i64>, String> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("更新偏好 {key} 必须为整数")),
    }
}

fn serialize_preferences(preferences: &UpdatePreferences) -> Result<String, String> {
    validate_preferences(preferences)?;
    let mut body = Map::new();
    body.insert("version".to_string(), json!(UPDATE_PREFERENCES_VERSION));
    body.insert("channel".to_string(), json!(preferences.channel.key()));
    body.insert("auto_check".to_string(), json!(preferences.auto_check));
    if let Some(last) = preferences.last_auto_check_at {
        body.insert("last_auto_check_at".to_string(), json!(last));
    }
    if let (Some(version), Some(at), Some(until)) = (
        preferences.deferred_version.as_deref(),
        preferences.deferred_at,
        preferences.deferred_until,
    ) {
        body.insert("deferred_version".to_string(), json!(version));
        body.insert("deferred_at".to_string(), json!(at));
        body.insert("deferred_until".to_string(), json!(until));
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(body))
        .map_err(|error| format!("序列化更新偏好失败：{error}"))?;
    text.push('\n');
    if text.len() as u64 > MAX_PREFERENCES_BYTES {
        return Err(format!("更新偏好超过 {MAX_PREFERENCES_BYTES} 字节上限"));
    }
    Ok(text)
}

fn validate_preferences(preferences: &UpdatePreferences) -> Result<(), String> {
    match (
        preferences.deferred_version.as_deref(),
        preferences.deferred_at,
        preferences.deferred_until,
    ) {
        (None, None, None) => Ok(()),
        (Some(version), Some(at), Some(until)) => {
            validate_version(version)?;
            let expected = at
                .checked_add(REMINDER_DEFER_SECONDS)
                .ok_or_else(|| "更新偏好推迟时间超出范围".to_string())?;
            if until != expected {
                return Err("更新偏好推迟截止时间无效".to_string());
            }
            Ok(())
        }
        _ => Err("更新偏好推迟字段不完整".to_string()),
    }
}

fn validate_version(version: &str) -> Result<(), String> {
    if version.is_empty() {
        return Err("版本号不能为空".to_string());
    }
    if version.len() > MAX_VERSION_LENGTH {
        return Err(format!("版本号超过 {MAX_VERSION_LENGTH} 字节上限"));
    }
    if version
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err("版本号不能包含空白或控制字符".to_string());
    }
    Ok(())
}

fn has_numbered_prerelease(version: &str) -> bool {
    let version = version
        .split_once('+')
        .map_or(version, |(version, _)| version);
    let Some((_, prerelease)) = version.split_once('-') else {
        return false;
    };
    ["preview.", "rc."].iter().any(|marker| {
        let Some(rest) = prerelease.strip_prefix(marker) else {
            return false;
        };
        let digits = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0 {
            return false;
        }
        matches!(
            rest.as_bytes().get(digits).copied(),
            None | Some(b'.' | b'-')
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use tempfile::TempDir;

    fn fixture(label: &str) -> (TempDir, PathBuf) {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root");
        let root = workspace_root
            .join("tmp")
            .join("um2api-s6-update-preferences");
        fs::create_dir_all(&root).expect("create workspace temp root");
        let temp = tempfile::Builder::new()
            .prefix(label)
            .tempdir_in(root)
            .expect("create fixture temp dir");
        let config_path = temp.path().join("instance").join("desktop.json");
        (temp, config_path)
    }

    fn updates_path(config_path: &Path) -> PathBuf {
        preferences_path(config_path).expect("preferences path")
    }

    fn preferences_bytes(version: &str) -> Vec<u8> {
        serialize_preferences(&UpdatePreferences::initial_for_version(version))
            .expect("serialize preferences")
            .into_bytes()
    }

    fn assert_no_temp_or_lock_files(directory: &Path, expected: &[&str]) {
        let mut names: Vec<String> = fs::read_dir(directory)
            .expect("read fixture directory")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mut expected: Vec<String> = expected.iter().map(|name| (*name).to_string()).collect();
        expected.sort();
        assert_eq!(names, expected);
    }

    #[cfg(unix)]
    fn create_directory_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn create_directory_link(target: &Path, link: &Path) -> bool {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    #[test]
    fn save_rechecks_corruption_before_persist_without_overwriting() {
        let (_temp, config_path) = fixture("corrupt-race");
        let original = UpdatePreferences::initial_for_version("1.0.0");
        save_for_config(&config_path, &original).expect("seed preferences");
        let path = updates_path(&config_path);
        let hook_path = path.clone();
        let _guard = install_test_hook(TestStage::BeforePersist, move || {
            fs::write(&hook_path, b"{not-json").expect("corrupt preferences");
        });
        let mut candidate = original.clone();
        candidate.select_channel(UpdateChannel::Preview);

        let error = save_for_config(&config_path, &candidate)
            .expect_err("corrupt file must not be overwritten");
        assert!(error.contains("损坏"), "{error}");
        assert!(error.contains("未覆盖"), "{error}");
        assert_eq!(fs::read(&path).expect("read corrupt fixture"), b"{not-json");
        assert_no_temp_or_lock_files(
            path.parent().expect("preferences parent"),
            &["updates.json"],
        );
    }

    #[test]
    fn save_rejects_replaced_file_before_persist() {
        let (temp, config_path) = fixture("replaced-file");
        let original = UpdatePreferences::initial_for_version("1.0.0");
        save_for_config(&config_path, &original).expect("seed preferences");
        let path = updates_path(&config_path);
        let backup = temp.path().join("original.json");
        let mut foreign = UpdatePreferences::initial_for_version("1.0.0");
        foreign.set_auto_check(false);
        let foreign_bytes = serialize_preferences(&foreign)
            .expect("serialize foreign preferences")
            .into_bytes();
        let hook_path = path.clone();
        let hook_backup = backup.clone();
        let hook_bytes = foreign_bytes.clone();
        let _guard = install_test_hook(TestStage::BeforePersist, move || {
            fs::rename(&hook_path, &hook_backup).expect("move original aside");
            fs::write(&hook_path, &hook_bytes).expect("write foreign preferences");
        });
        let mut candidate = original.clone();
        candidate.select_channel(UpdateChannel::Preview);

        let error = save_for_config(&config_path, &candidate)
            .expect_err("replaced file must not be overwritten");
        assert!(error.contains("冲突"), "{error}");
        assert!(error.contains("未覆盖"), "{error}");
        assert_eq!(
            fs::read(&path).expect("read foreign fixture"),
            foreign_bytes
        );
        assert_no_temp_or_lock_files(
            path.parent().expect("preferences parent"),
            &["updates.json"],
        );
    }

    #[test]
    fn save_rejects_foreign_file_created_before_persist() {
        let (_temp, config_path) = fixture("created-file");
        let path = updates_path(&config_path);
        fs::create_dir_all(path.parent().expect("preferences parent"))
            .expect("create fixture parent");
        let mut foreign = UpdatePreferences::initial_for_version("1.0.0-preview.1");
        foreign.set_auto_check(false);
        let foreign_bytes = serialize_preferences(&foreign)
            .expect("serialize foreign preferences")
            .into_bytes();
        let hook_path = path.clone();
        let hook_bytes = foreign_bytes.clone();
        let _guard = install_test_hook(TestStage::BeforePersist, move || {
            fs::write(&hook_path, &hook_bytes).expect("write foreign preferences");
        });
        let candidate = UpdatePreferences::initial_for_version("1.0.0");

        let error = save_for_config(&config_path, &candidate)
            .expect_err("foreign file must not be overwritten");
        assert!(error.contains("冲突"), "{error}");
        assert!(error.contains("未覆盖"), "{error}");
        assert_eq!(
            fs::read(&path).expect("read foreign fixture"),
            foreign_bytes
        );
        assert_no_temp_or_lock_files(
            path.parent().expect("preferences parent"),
            &["updates.json"],
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_rejects_file_replaced_with_symlink_before_persist() {
        use std::os::unix::fs::symlink;

        let (temp, config_path) = fixture("replaced-link");
        let original = UpdatePreferences::initial_for_version("1.0.0");
        save_for_config(&config_path, &original).expect("seed preferences");
        let path = updates_path(&config_path);
        let secret = temp.path().join("secret.json");
        let secret_bytes = preferences_bytes("1.0.0-preview.1");
        fs::write(&secret, &secret_bytes).expect("write secret fixture");
        let hook_path = path.clone();
        let hook_secret = secret.clone();
        let _guard = install_test_hook(TestStage::BeforePersist, move || {
            fs::remove_file(&hook_path).expect("remove original fixture");
            symlink(&hook_secret, &hook_path).expect("replace with symlink");
        });
        let mut candidate = original.clone();
        candidate.select_channel(UpdateChannel::Preview);

        let error =
            save_for_config(&config_path, &candidate).expect_err("symlink must not be replaced");
        assert!(error.contains("未覆盖"), "{error}");
        assert!(fs::symlink_metadata(&path)
            .expect("link metadata")
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read(&secret).expect("read secret fixture"),
            secret_bytes
        );
        assert_eq!(fs::read_link(&path).expect("symlink target"), secret);
        assert_no_temp_or_lock_files(
            path.parent().expect("preferences parent"),
            &["updates.json"],
        );
        assert_no_temp_or_lock_files(temp.path(), &["instance", "secret.json"]);
    }

    #[cfg(windows)]
    #[test]
    fn save_rejects_reparse_file_replacement_before_persist() {
        use std::os::windows::fs::MetadataExt;

        let (temp, config_path) = fixture("replaced-reparse");
        let original = UpdatePreferences::initial_for_version("1.0.0");
        save_for_config(&config_path, &original).expect("seed preferences");
        let path = updates_path(&config_path);
        let foreign_dir = temp.path().join("foreign");
        fs::create_dir(&foreign_dir).expect("create foreign directory");
        let foreign_bytes = preferences_bytes("1.0.0-preview.1");
        let foreign_path = foreign_dir.join(UPDATE_PREFERENCES_FILE);
        fs::write(&foreign_path, &foreign_bytes).expect("write foreign preferences");
        let hook_path = path.clone();
        let hook_foreign = foreign_dir.clone();
        let _guard = install_test_hook(TestStage::BeforePersist, move || {
            fs::remove_file(&hook_path).expect("remove original fixture");
            assert!(
                create_directory_link(&hook_foreign, &hook_path),
                "create reparse replacement"
            );
        });
        let mut candidate = original.clone();
        candidate.select_channel(UpdateChannel::Preview);

        let error = save_for_config(&config_path, &candidate)
            .expect_err("reparse replacement must not be overwritten");
        assert!(error.contains("未覆盖"), "{error}");
        assert!(
            fs::symlink_metadata(&path)
                .expect("replacement metadata")
                .file_attributes()
                & 0x400
                != 0
        );
        assert_eq!(
            fs::read(&foreign_path).expect("read foreign preferences"),
            foreign_bytes
        );
        assert_no_temp_or_lock_files(&foreign_dir, &["updates.json"]);
    }

    #[test]
    fn save_rejects_replaced_parent_before_temp() {
        let (temp, config_path) = fixture("replaced-parent");
        let original = UpdatePreferences::initial_for_version("1.0.0");
        save_for_config(&config_path, &original).expect("seed preferences");
        let path = updates_path(&config_path);
        let instance = path.parent().expect("instance dir").to_path_buf();
        let backup = temp.path().join("instance-backup");
        let foreign_dir = temp.path().join("foreign");
        fs::create_dir(&foreign_dir).expect("create foreign directory");
        let foreign_bytes = preferences_bytes("1.0.0-preview.1");
        let foreign_path = foreign_dir.join(UPDATE_PREFERENCES_FILE);
        fs::write(&foreign_path, &foreign_bytes).expect("write foreign preferences");

        let swapped = Arc::new(AtomicBool::new(false));
        let hook_swapped = Arc::clone(&swapped);
        let hook_instance = instance.clone();
        let hook_backup = backup.clone();
        let hook_foreign = foreign_dir.clone();
        let _guard = install_test_hook(TestStage::BeforeTemp, move || {
            if fs::rename(&hook_instance, &hook_backup).is_err() {
                return;
            }
            if !create_directory_link(&hook_foreign, &hook_instance) {
                let _ = fs::rename(&hook_backup, &hook_instance);
                return;
            }
            hook_swapped.store(true, Ordering::SeqCst);
        });
        let mut candidate = original.clone();
        candidate.select_channel(UpdateChannel::Preview);

        let result = save_for_config(&config_path, &candidate);
        assert_eq!(
            fs::read(&foreign_path).expect("read foreign preferences"),
            foreign_bytes
        );
        if swapped.load(Ordering::SeqCst) {
            let error = result.expect_err("replaced parent must not be written through");
            assert!(error.contains("未覆盖"), "{error}");
            assert_no_temp_or_lock_files(&foreign_dir, &["updates.json"]);
        } else {
            result.expect("blocked parent replacement must not corrupt save");
            assert_eq!(
                loaded_preferences(load_for_config(&config_path, "1.0.0")).channel(),
                UpdateChannel::Preview
            );
            assert_no_temp_or_lock_files(&instance, &["updates.json"]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn load_rejects_file_replaced_with_symlink_before_open() {
        use std::os::unix::fs::symlink;

        let (temp, config_path) = fixture("load-file-link");
        let path = updates_path(&config_path);
        fs::create_dir_all(path.parent().expect("preferences parent"))
            .expect("create fixture parent");
        fs::write(&path, preferences_bytes("1.0.0")).expect("write original fixture");
        let secret = temp.path().join("secret.json");
        let secret_bytes = preferences_bytes("1.0.0-preview.1");
        fs::write(&secret, &secret_bytes).expect("write secret fixture");
        let hook_path = path.clone();
        let hook_secret = secret.clone();
        let _guard = install_test_hook(TestStage::AfterParentBeforeFileOpen, move || {
            fs::remove_file(&hook_path).expect("remove original fixture");
            symlink(&hook_secret, &hook_path).expect("replace with symlink");
        });

        let outcome = load_for_config(&config_path, "1.0.0");
        assert!(
            matches!(outcome, UpdatePreferencesLoad::Unreadable(_)),
            "{outcome:?}"
        );
        assert_eq!(
            fs::read(&secret).expect("read secret fixture"),
            secret_bytes
        );
    }

    #[test]
    fn load_rejects_replaced_parent_before_open() {
        let (temp, config_path) = fixture("load-parent");
        let path = updates_path(&config_path);
        fs::create_dir_all(path.parent().expect("preferences parent"))
            .expect("create fixture parent");
        fs::write(&path, preferences_bytes("1.0.0")).expect("write original fixture");
        let instance = path.parent().expect("instance dir").to_path_buf();
        let backup = temp.path().join("instance-backup");
        let foreign_dir = temp.path().join("foreign");
        fs::create_dir(&foreign_dir).expect("create foreign directory");
        let foreign_bytes = preferences_bytes("1.0.0-preview.1");
        fs::write(foreign_dir.join(UPDATE_PREFERENCES_FILE), &foreign_bytes)
            .expect("write foreign preferences");

        let swapped = Arc::new(AtomicBool::new(false));
        let hook_swapped = Arc::clone(&swapped);
        let hook_instance = instance.clone();
        let hook_backup = backup.clone();
        let hook_foreign = foreign_dir.clone();
        let _guard = install_test_hook(TestStage::AfterParentBeforeFileOpen, move || {
            if fs::rename(&hook_instance, &hook_backup).is_err() {
                return;
            }
            if !create_directory_link(&hook_foreign, &hook_instance) {
                let _ = fs::rename(&hook_backup, &hook_instance);
                return;
            }
            hook_swapped.store(true, Ordering::SeqCst);
        });

        let outcome = load_for_config(&config_path, "1.0.0");
        assert_eq!(
            fs::read(foreign_dir.join(UPDATE_PREFERENCES_FILE)).expect("read foreign preferences"),
            foreign_bytes
        );
        if swapped.load(Ordering::SeqCst) {
            assert!(
                matches!(outcome, UpdatePreferencesLoad::Unreadable(_)),
                "{outcome:?}"
            );
        } else {
            assert_eq!(loaded_preferences(outcome).channel(), UpdateChannel::Stable);
        }
    }

    fn loaded_preferences(outcome: UpdatePreferencesLoad) -> UpdatePreferences {
        match outcome {
            UpdatePreferencesLoad::Loaded(preferences) => preferences,
            other => panic!("expected loaded preferences, got {other:?}"),
        }
    }
}
