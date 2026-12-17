//! 更新偏好与检查时间策略。
//!
//! 偏好独立保存在调用方传入的 `desktop.json` 同目录下的 `updates.json`，不修改
//! 旧配置，也不进入配置导入。所有时间判断都由调用方显式传入 Unix 秒，本模块不
//! 读取系统时钟、不访问网络、不启动 UI。
//!
//! 读取结果区分缺失、损坏和不可读。损坏或不可读时，调用方不得发起自动检查，
//! 也不得用默认值覆盖原文件；用户显式触发的手动检查始终允许。只有明确保存时才
//! 创建目录，文件大小有上限，并通过同目录临时文件原子替换。Windows 上符号链接
//! 和重解析点会被拒绝。

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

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
    let path = match preferences_path(desktop_config_path) {
        Ok(path) => path,
        Err(reason) => return UpdatePreferencesLoad::Unreadable(reason),
    };
    match read_preferences_file(&path) {
        Ok(Some(preferences)) => UpdatePreferencesLoad::Loaded(preferences),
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
/// Windows 上父路径或目标文件为符号链接、重解析点时拒绝写入。
pub fn save_for_config(
    desktop_config_path: &Path,
    preferences: &UpdatePreferences,
) -> Result<(), String> {
    let path = preferences_path(desktop_config_path)?;
    let text = serialize_preferences(preferences)?;
    let parent = path
        .parent()
        .ok_or_else(|| "更新偏好路径没有父目录".to_string())?;

    match read_preferences_file(&path) {
        Ok(_) => {}
        Err(ReadFailure::Corrupt(reason)) => {
            return Err(format!("更新偏好文件损坏，未覆盖原文件：{reason}"));
        }
        Err(ReadFailure::Unreadable(reason)) => {
            return Err(format!("更新偏好文件不可读，未覆盖原文件：{reason}"));
        }
    }

    fs::create_dir_all(parent).map_err(|error| format!("创建更新偏好目录失败：{error}"))?;
    ensure_safe_parent(parent)
        .map_err(|reason| format!("更新偏好路径不可用，未覆盖原文件：{reason}"))?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if is_link_or_reparse(&metadata) => {
            return Err("更新偏好路径是符号链接或重解析点，未覆盖原文件".to_string());
        }
        Ok(metadata) if !metadata.is_file() => {
            return Err("更新偏好路径不是普通文件，未覆盖原文件".to_string());
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("检查更新偏好文件失败：{error}")),
    }

    let mut temp = tempfile::Builder::new()
        .prefix(".updates-")
        .tempfile_in(parent)
        .map_err(|error| format!("创建更新偏好临时文件失败：{error}"))?;
    writeln!(temp, "{text}")
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|error| format!("写入更新偏好临时文件失败：{error}"))?;
    temp.persist(&path)
        .map_err(|error| format!("替换更新偏好文件失败：{}", error.error))?;
    Ok(())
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

fn read_preferences_file(path: &Path) -> Result<Option<UpdatePreferences>, ReadFailure> {
    let parent = path
        .parent()
        .ok_or_else(|| ReadFailure::Unreadable("更新偏好路径没有父目录".to_string()))?;
    ensure_safe_parent(parent).map_err(ReadFailure::Unreadable)?;

    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ReadFailure::Unreadable(format!(
                "检查更新偏好文件失败：{error}"
            )));
        }
    };
    if is_link_or_reparse(&metadata) {
        return Err(ReadFailure::Unreadable(
            "更新偏好路径是符号链接或重解析点，拒绝访问".to_string(),
        ));
    }
    if !metadata.is_file() {
        return Err(ReadFailure::Unreadable(
            "更新偏好路径不是普通文件，拒绝访问".to_string(),
        ));
    }
    if metadata.len() > MAX_PREFERENCES_BYTES {
        return Err(ReadFailure::Corrupt(format!(
            "更新偏好文件超过 {MAX_PREFERENCES_BYTES} 字节上限"
        )));
    }

    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ReadFailure::Unreadable(format!(
                "读取更新偏好失败：{error}"
            )));
        }
    };
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_PREFERENCES_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| ReadFailure::Unreadable(format!("读取更新偏好失败：{error}")))?;
    if bytes.len() as u64 > MAX_PREFERENCES_BYTES {
        return Err(ReadFailure::Corrupt(format!(
            "更新偏好文件超过 {MAX_PREFERENCES_BYTES} 字节上限"
        )));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| ReadFailure::Corrupt("更新偏好文件不是有效 UTF-8".to_string()))?;
    parse_preferences(&text)
        .map(Some)
        .map_err(ReadFailure::Corrupt)
}

fn ensure_safe_parent(parent: &Path) -> Result<(), String> {
    let mut current = Some(parent);
    while let Some(path) = current {
        if path.as_os_str().is_empty() {
            break;
        }
        match fs::symlink_metadata(path) {
            Ok(metadata) => {
                if is_link_or_reparse(&metadata) {
                    return Err("更新偏好路径包含符号链接或重解析点，拒绝访问".to_string());
                }
                if !metadata.is_dir() {
                    return Err("更新偏好路径的上级不是目录，拒绝访问".to_string());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!("检查更新偏好目录失败：{error}"));
            }
        }
        current = path.parent();
    }
    Ok(())
}

fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        return metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    }
    #[cfg(not(windows))]
    {
        false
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
    let channel = UpdateChannel::parse(channel_text)
        .ok_or_else(|| format!("更新偏好 channel 无效：{channel_text}"))?;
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
