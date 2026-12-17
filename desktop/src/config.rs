//! Saved desktop settings: `%LOCALAPPDATA%\UM2API\desktop.json` for installed
//! builds, or `<exe_dir>/data/desktop.json` for portable builds.
//!
//! Stores the instance's model API port, whether first-run login was deferred,
//! the theme and the page filters that must survive a restart.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::retention::RetentionConfig;

mod appearance;
pub mod update;

pub(crate) use appearance::{format_rgb, is_local_absolute_path, parse_rgb};
pub use appearance::{BackgroundTint, DarkStyle, Look, Material};

pub const DEFAULT_MODEL_API_PORT: u16 = 7999;
pub const MODEL_API_HOST: &str = "127.0.0.1";
pub const CONFIG_VERSION: i64 = 2;

/// The overview auto-refresh interval. `Off` stops the timer without changing the
/// manual refresh action.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AutoRefresh {
    #[default]
    Five,
    Fifteen,
    Thirty,
    Sixty,
    Off,
}

impl AutoRefresh {
    pub fn seconds(self) -> i32 {
        match self {
            Self::Five => 5,
            Self::Fifteen => 15,
            Self::Thirty => 30,
            Self::Sixty => 60,
            Self::Off => 0,
        }
    }

    pub fn from_seconds(seconds: i32) -> Option<Self> {
        match seconds {
            5 => Some(Self::Five),
            15 => Some(Self::Fifteen),
            30 => Some(Self::Thirty),
            60 => Some(Self::Sixty),
            0 => Some(Self::Off),
            _ => None,
        }
    }

    /// The segmented-control index used by the overview chart.
    pub fn index(self) -> i32 {
        match self {
            Self::Five => 0,
            Self::Fifteen => 1,
            Self::Thirty => 2,
            Self::Sixty => 3,
            Self::Off => 4,
        }
    }
}

/// The usage/request time range. Both pages share the same five buckets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TimeRange {
    #[default]
    Today,
    Yesterday,
    Day,
    Week,
    Month,
    All,
}

impl TimeRange {
    pub fn index(self) -> i32 {
        match self {
            Self::Today => 0,
            Self::Yesterday => 5,
            Self::Day => 1,
            Self::Week => 2,
            Self::Month => 3,
            Self::All => 4,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Day,
            2 => Self::Week,
            3 => Self::Month,
            4 => Self::All,
            5 => Self::Yesterday,
            _ => Self::Today,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Yesterday => "yesterday",
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::All => "all",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "today" => Some(Self::Today),
            "yesterday" => Some(Self::Yesterday),
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            "30d" => Some(Self::Month),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// The request-result filter. The six result kinds match the request page's
/// dropdown; `All` is the first entry and the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RequestResult {
    #[default]
    All,
    Success,
    Failed,
    Truncated,
    ClientDisconnected,
    Cancelled,
    Unknown,
    Retried,
}

impl RequestResult {
    pub fn index(self) -> i32 {
        match self {
            Self::All => 0,
            Self::Success => 1,
            Self::Failed => 2,
            Self::Truncated => 3,
            Self::ClientDisconnected => 4,
            Self::Cancelled => 5,
            Self::Unknown => 6,
            Self::Retried => 7,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Success,
            2 => Self::Failed,
            3 => Self::Truncated,
            4 => Self::ClientDisconnected,
            5 => Self::Cancelled,
            6 => Self::Unknown,
            7 => Self::Retried,
            _ => Self::All,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Truncated => "truncated",
            Self::ClientDisconnected => "client_disconnected",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
            Self::Retried => "retried",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "all" => Some(Self::All),
            "success" => Some(Self::Success),
            "failed" => Some(Self::Failed),
            "truncated" => Some(Self::Truncated),
            "client_disconnected" => Some(Self::ClientDisconnected),
            "cancelled" => Some(Self::Cancelled),
            "unknown" => Some(Self::Unknown),
            "retried" => Some(Self::Retried),
            _ => None,
        }
    }
}

/// The log page's time range. The live bucket is the file tail; the rest are
/// history reads. `Day` and `All` are appended after the original four indices so
/// an older saved document keeps its meaning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogRange {
    #[default]
    Live,
    Today,
    Week,
    Month,
    Day,
    All,
}

impl LogRange {
    pub fn index(self) -> i32 {
        match self {
            Self::Live => 0,
            Self::Today => 1,
            Self::Week => 2,
            Self::Month => 3,
            Self::Day => 4,
            Self::All => 5,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Today,
            2 => Self::Week,
            3 => Self::Month,
            4 => Self::Day,
            5 => Self::All,
            _ => Self::Live,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Today => "today",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Day => "24h",
            Self::All => "all",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "live" => Some(Self::Live),
            "today" => Some(Self::Today),
            "7d" => Some(Self::Week),
            "30d" => Some(Self::Month),
            "24h" => Some(Self::Day),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// The log page's level filter as a bitmask. An empty selection shows every
/// level, including ungraded rows; selecting levels narrows the gateway query.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogLevels(u8);

impl LogLevels {
    pub const ERROR: u8 = 1;
    pub const WARN: u8 = 2;
    pub const INFO: u8 = 4;
    pub const DEBUG: u8 = 8;

    pub fn from_flags(error: bool, warn: bool, info: bool, debug: bool) -> Self {
        let mut mask = 0;
        if error {
            mask |= Self::ERROR;
        }
        if warn {
            mask |= Self::WARN;
        }
        if info {
            mask |= Self::INFO;
        }
        if debug {
            mask |= Self::DEBUG;
        }
        Self(mask)
    }

    pub fn from_mask(mask: u8) -> Self {
        Self(mask & (Self::ERROR | Self::WARN | Self::INFO | Self::DEBUG))
    }

    pub fn mask(self) -> u8 {
        self.0
    }

    pub fn flags(self) -> (bool, bool, bool, bool) {
        (
            self.0 & Self::ERROR != 0,
            self.0 & Self::WARN != 0,
            self.0 & Self::INFO != 0,
            self.0 & Self::DEBUG != 0,
        )
    }

    pub fn toggle(self, level: &str) -> Self {
        let bit = match level.to_ascii_lowercase().as_str() {
            "error" => Self::ERROR,
            "warn" | "warning" => Self::WARN,
            "info" => Self::INFO,
            "debug" => Self::DEBUG,
            _ => return self,
        };
        Self(self.0 ^ bit)
    }

    pub fn matches(self, level: &str) -> bool {
        if self.0 == 0 {
            return true;
        }
        match level.to_ascii_lowercase().as_str() {
            "error" => self.0 & Self::ERROR != 0,
            "warn" | "warning" => self.0 & Self::WARN != 0,
            "info" => self.0 & Self::INFO != 0,
            "debug" => self.0 & Self::DEBUG != 0,
            _ => false,
        }
    }

    /// The saved values in the gateway's closed-set order.
    pub fn keys(self) -> Vec<&'static str> {
        let mut levels = Vec::new();
        if self.0 & Self::ERROR != 0 {
            levels.push("error");
        }
        if self.0 & Self::WARN != 0 {
            levels.push("warn");
        }
        if self.0 & Self::INFO != 0 {
            levels.push("info");
        }
        if self.0 & Self::DEBUG != 0 {
            levels.push("debug");
        }
        levels
    }

    /// Reads the saved value. The current document stores an array of level
    /// names; an older document stored one of `all/info/warn/error/raw`, and both
    /// keep their meaning.
    pub fn parse_value(value: &Value) -> Option<Self> {
        match value {
            Value::String(text) => match text.as_str() {
                "all" => Some(Self::default()),
                "info" => Some(Self::from_mask(Self::INFO)),
                "warn" => Some(Self::from_mask(Self::WARN)),
                "error" => Some(Self::from_mask(Self::ERROR)),
                "raw" => Some(Self::from_mask(Self::DEBUG)),
                _ => None,
            },
            Value::Array(items) => {
                let mut levels = Self::default();
                for item in items {
                    let bit = match item.as_str()? {
                        "error" => Self::ERROR,
                        "warn" => Self::WARN,
                        "info" => Self::INFO,
                        "debug" => Self::DEBUG,
                        _ => return None,
                    };
                    levels.0 |= bit;
                }
                Some(levels)
            }
            _ => None,
        }
    }
}

/// Whether the rail shows labels or only icons.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SidebarMode {
    #[default]
    Expanded,
    IconsOnly,
}

impl SidebarMode {
    pub fn index(self) -> i32 {
        match self {
            Self::Expanded => 0,
            Self::IconsOnly => 1,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::IconsOnly,
            _ => Self::Expanded,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Expanded => "expanded",
            Self::IconsOnly => "icons",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "expanded" => Some(Self::Expanded),
            "icons" => Some(Self::IconsOnly),
            _ => None,
        }
    }
}

/// The reduced-motion preference. `System` follows the Windows setting; `Reduced`
/// turns animations off regardless of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MotionPreference {
    #[default]
    System,
    Reduced,
}

impl MotionPreference {
    pub fn index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::Reduced => 1,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Reduced,
            _ => Self::System,
        }
    }

    pub fn allows(self, system_allows: bool) -> bool {
        match self {
            Self::System => system_allows,
            Self::Reduced => false,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Reduced => "reduced",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "system" => Some(Self::System),
            "reduced" => Some(Self::Reduced),
            _ => None,
        }
    }
}

pub const ZOOM_LEVELS: [u16; 5] = [90, 100, 110, 125, 150];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zoom(u16);
impl Default for Zoom {
    fn default() -> Self {
        Self(100)
    }
}
impl Zoom {
    pub fn new(percent: u16) -> Option<Self> {
        ZOOM_LEVELS.contains(&percent).then_some(Self(percent))
    }
    pub fn percent(self) -> u16 {
        self.0
    }
    pub fn step(self, direction: i32) -> Self {
        let index = ZOOM_LEVELS.iter().position(|&p| p == self.0).unwrap_or(1);
        Self(ZOOM_LEVELS[(index as i32 + direction).clamp(0, 4) as usize])
    }
}

/// Every page setting that survives a restart.
pub const NOTICES: [(&str, &str, bool); 10] = [
    ("enabled", "允许系统通知", true),
    ("duo", "Duo 需要确认", true),
    ("manual", "需要人工处理登录", true),
    ("password", "账号密码错误", true),
    ("gateway_failed", "网关恢复失败", true),
    ("upstream", "上游持续不可用", true),
    ("batch", "模型批量测试完成", true),
    ("gateway_restored", "网关已恢复", false),
    ("auth_restored", "自动重新登录成功", false),
    ("request_failed", "单次请求失败", false),
];
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationSettings(pub [bool; NOTICES.len()]);
impl Default for NotificationSettings {
    fn default() -> Self {
        Self(NOTICES.map(|(_, _, default)| default))
    }
}
impl NotificationSettings {
    pub fn allows(&self, key: &str) -> bool {
        self.0[0]
            && NOTICES
                .iter()
                .position(|entry| entry.0 == key)
                .is_some_and(|i| self.0[i])
    }
    fn json(&self) -> Value {
        Value::Object(
            NOTICES
                .iter()
                .enumerate()
                .map(|(i, (key, _, _))| (key.to_string(), Value::Bool(self.0[i])))
                .collect(),
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub gateway_limits: um_gateway::config::DesktopLimits,
    pub disable_recovery: bool,
    pub notifications: NotificationSettings,
    pub compact: bool,
    pub zoom: Zoom,
    pub auto_refresh: AutoRefresh,
    pub usage_range: TimeRange,
    pub request_range: TimeRange,
    pub request_result: RequestResult,
    pub request_search: String,
    pub log_range: LogRange,
    pub log_level: LogLevels,
    pub log_keyword: String,
    pub sidebar: SidebarMode,
    pub reduced_motion: MotionPreference,
    pub reduce_transparency: bool,
    /// The primary accent color: the theme's restrained default, or the Windows
    /// accent color when the platform provides one.
    pub accent: AccentMode,
    pub look: Look,
    /// Whether the app is registered to start with Windows.
    pub launch_at_login: bool,
    /// Where the usage CSV export is written. `None` means
    /// `<instance_dir>/exports/usage.csv`.
    pub export_dir: Option<PathBuf>,
    /// The request page's manual chart disclosure choice. `None` means no
    /// explicit choice yet. The request chart starts expanded.
    pub request_chart_collapsed: Option<bool>,
}

/// The saved appearance choice. `System` follows the Windows app theme; the two
/// explicit modes ignore it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    /// Reads the persisted value. Unknown text and any non-string JSON value fall
    /// back to `System`, so an older or hand-edited file keeps the port working.
    pub fn parse(text: &str) -> Self {
        match text {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// The primary accent choice. `Unified` keeps the theme's restrained accent;
/// `System` follows the Windows accent color.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AccentMode {
    #[default]
    Unified,
    System,
}

impl AccentMode {
    pub fn key(self) -> &'static str {
        match self {
            Self::Unified => "unified",
            Self::System => "system",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "unified" => Some(Self::Unified),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopConfig {
    pub model_api_port: u16,
    pub intro_dismissed: bool,
    pub tray_hint_seen: bool,
    pub theme: ThemeMode,
    pub settings: Settings,
    pub retention: RetentionConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    /// No settings file yet. This is a legal first-open state, not an error.
    Missing,
    Loaded(DesktopConfig),
    /// The file exists but is unreadable, corrupt or invalid. The caller keeps
    /// the defaults and must show the reason instead of pretending success.
    Invalid(String),
}

impl DesktopConfig {
    /// Called only after the user has successfully hidden the main window.
    pub fn take_tray_hint(&mut self) -> bool {
        !std::mem::replace(&mut self.tray_hint_seen, true)
            && self.settings.notifications.allows("enabled")
    }
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self {
            model_api_port: DEFAULT_MODEL_API_PORT,
            intro_dismissed: false,
            tray_hint_seen: false,
            theme: ThemeMode::System,
            settings: Settings::default(),
            retention: RetentionConfig::default(),
        }
    }
}

/// The installed data directory under the caller-supplied local app data root.
pub fn config_dir(local_app_data: &Path) -> PathBuf {
    local_app_data.join(APP_DATA_DIR_NAME)
}

pub fn config_path(local_app_data: &Path) -> PathBuf {
    config_dir(local_app_data).join(CONFIG_FILE_NAME)
}

pub const APP_DATA_DIR_NAME: &str = "UM2API";
pub const PORTABLE_FLAG_FILE: &str = "portable.flag";
pub const CONFIG_FILE_NAME: &str = "desktop.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataRootMode {
    Installed,
    Portable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataLocation {
    pub mode: DataRootMode,
    pub app_data_root: PathBuf,
    pub config_path: PathBuf,
}

fn executable_dir(exe: &Path) -> Result<&Path, String> {
    if !exe.is_absolute() || exe.file_name().is_none() {
        return Err("当前程序路径不是有效的绝对文件路径，无法定位应用数据目录".to_string());
    }
    exe.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| "当前程序路径缺少所在目录，无法定位应用数据目录".to_string())
}

/// Resolves the one data location used by both installed and portable builds.
///
/// Installed builds use `%LOCALAPPDATA%\UM2API`. Portable builds are selected
/// only by a regular `portable.flag` beside the current executable and use
/// `<exe_dir>/data` without requiring `LOCALAPPDATA`. The legacy `Chat2API`
/// directory is never probed or used.
pub fn resolve_data_location(
    exe: &Path,
    local_app_data: Option<&OsStr>,
) -> Result<DataLocation, String> {
    let exe_dir = executable_dir(exe)?;
    let portable_flag = exe_dir.join(PORTABLE_FLAG_FILE);
    let mode = match std::fs::symlink_metadata(&portable_flag) {
        Ok(metadata) => {
            let file_type = metadata.file_type();
            if file_type.is_symlink() {
                return Err(format!(
                    "便携标记 {PORTABLE_FLAG_FILE} 不能是文件链接，无法定位应用数据目录"
                ));
            }
            if !file_type.is_file() {
                return Err(format!(
                    "便携标记 {PORTABLE_FLAG_FILE} 不是普通文件，无法定位应用数据目录"
                ));
            }
            DataRootMode::Portable
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => DataRootMode::Installed,
        Err(error) => {
            return Err(format!(
                "无法读取便携标记 {PORTABLE_FLAG_FILE}，无法定位应用数据目录：{error}"
            ));
        }
    };
    let app_data_root = match mode {
        DataRootMode::Portable => exe_dir.join("data"),
        DataRootMode::Installed => {
            let local = local_app_data
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "LOCALAPPDATA 未设置，无法定位 UM2API 应用数据目录".to_string())?;
            let local_path = Path::new(local);
            if !local_path.is_absolute() {
                return Err("LOCALAPPDATA 不是绝对路径，无法定位 UM2API 应用数据目录".to_string());
            }
            config_dir(local_path)
        }
    };
    Ok(DataLocation {
        mode,
        config_path: app_data_root.join(CONFIG_FILE_NAME),
        app_data_root,
    })
}

/// Resolves the data location and ensures its root directory exists before any
/// config, credential or gateway side effects begin.
pub fn prepare_data_location(
    exe: &Path,
    local_app_data: Option<&OsStr>,
) -> Result<DataLocation, String> {
    let location = resolve_data_location(exe, local_app_data)?;
    std::fs::create_dir_all(&location.app_data_root)
        .map_err(|error| format!("无法创建 UM2API 应用数据目录：{error}"))?;
    let metadata = std::fs::symlink_metadata(&location.app_data_root)
        .map_err(|error| format!("无法确认 UM2API 应用数据目录：{error}"))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err("UM2API 数据目录不能是链接。请使用独立的本地文件夹。".into());
        }
    }
    if !metadata.is_dir() {
        return Err("UM2API 应用数据目录不是目录".to_string());
    }
    Ok(location)
}

fn current_data_location() -> Result<DataLocation, String> {
    let exe = std::env::current_exe().map_err(|error| format!("无法定位当前程序：{error}"))?;
    let local = std::env::var_os("LOCALAPPDATA");
    resolve_data_location(&exe, local.as_deref())
}

/// The unified data root of the current executable.
pub fn app_data_root() -> Result<PathBuf, String> {
    current_data_location().map(|location| location.app_data_root)
}

/// The settings file under the unified data root.
pub fn default_config_path() -> Result<PathBuf, String> {
    current_data_location().map(|location| location.config_path)
}

pub fn model_api_bind(config: &DesktopConfig) -> String {
    format!("{MODEL_API_HOST}:{}", config.model_api_port)
}

pub fn validate_port(text: &str) -> Result<u16, String> {
    let trimmed = text.trim();
    let port = trimmed
        .parse::<u16>()
        .map_err(|_| "端口必须是 1-65535 的整数".to_string())?;
    if port == 0 {
        return Err("端口必须在 1-65535".to_string());
    }
    Ok(port)
}

pub fn parse_config(text: &str) -> Result<DesktopConfig, String> {
    parse_config_with_warnings(text).map(|(config, _)| config)
}

/// Parses the saved document and keeps a reason for every optional page setting
/// that was present but invalid. A missing setting is a legal older document and
/// keeps its default without a warning; a corrupt required field stays an error.
pub fn parse_config_with_warnings(text: &str) -> Result<(DesktopConfig, Vec<String>), String> {
    let body: Value =
        serde_json::from_str(text).map_err(|error| format!("配置不是有效 JSON：{error}"))?;
    let port = body
        .get("model_api_port")
        .ok_or_else(|| "配置缺少 model_api_port".to_string())?
        .as_u64()
        .ok_or_else(|| "配置 model_api_port 不是整数".to_string())?;
    if port == 0 || port > u16::MAX as u64 {
        return Err("配置 model_api_port 超出 1-65535".to_string());
    }
    let intro_dismissed = match body.get("intro_dismissed") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| "配置 intro_dismissed 不是布尔值".to_string())?,
    };
    let theme = match body.get("theme") {
        Some(Value::String(text)) => ThemeMode::parse(text),
        _ => ThemeMode::System,
    };
    let (settings, warnings) = parse_settings(&body);
    let (retention, retention_warnings) = parse_retention(&body, RetentionConfig::default());
    let mut warnings = warnings;
    warnings.extend(retention_warnings);
    Ok((
        DesktopConfig {
            model_api_port: port as u16,
            intro_dismissed,
            tray_hint_seen: body
                .get("tray_hint_seen")
                .map(|v| {
                    v.as_bool()
                        .ok_or_else(|| "配置 tray_hint_seen 不是布尔值".to_string())
                })
                .transpose()?
                .unwrap_or(false),
            theme,
            settings,
            retention,
        },
        warnings,
    ))
}

pub(crate) fn retention_values(retention: &RetentionConfig) -> Value {
    serde_json::json!({
                "usage_ledger_days": retention.usage_ledger_days,
                "request_metadata_days": retention.request_metadata_days,
                "model_test_history_days": retention.model_test_history_days,
                "runtime_log_days": retention.runtime_log_days,
                "login_round_days": retention.login_round_days,
                "content_capture_hours": retention.content_capture_hours,
    })
}

pub(crate) fn parse_retention(
    body: &Value,
    mut retention: RetentionConfig,
) -> (RetentionConfig, Vec<String>) {
    let mut warnings = Vec::new();
    let Some(values) = body.get("retention") else {
        return (retention, warnings);
    };
    if !values.is_object() {
        warnings.push("配置 retention 无效（需要对象），已使用默认值".to_string());
        return (retention, warnings);
    }
    let mut days = |field: &str, target: &mut Option<u32>| {
        let Some(value) = values.get(field) else {
            return;
        };
        if value.is_null() {
            *target = None;
            return;
        }
        match value.as_u64().and_then(|value| u32::try_from(value).ok()) {
            Some(value) if RetentionConfig::is_valid_days(value) => *target = Some(value),
            _ => warnings.push(invalid_setting(field, "null 或 1-3650", "长期保留")),
        }
    };
    days("usage_ledger_days", &mut retention.usage_ledger_days);
    days(
        "request_metadata_days",
        &mut retention.request_metadata_days,
    );
    days(
        "model_test_history_days",
        &mut retention.model_test_history_days,
    );
    days("runtime_log_days", &mut retention.runtime_log_days);
    days("login_round_days", &mut retention.login_round_days);
    if let Some(value) = values.get("content_capture_hours") {
        match value.as_u64().and_then(|value| u32::try_from(value).ok()) {
            Some(value) if RetentionConfig::is_valid_capture_hours(value) => {
                retention.content_capture_hours = value
            }
            _ => warnings.push(invalid_setting("content_capture_hours", "1-720", "24 小时")),
        }
    }
    (retention, warnings)
}

fn parse_settings(body: &Value) -> (Settings, Vec<String>) {
    let mut settings = Settings::default();
    let mut warnings = Vec::new();

    if let Some(value) = body.get("compact") {
        if let Some(v) = value.as_bool() {
            settings.compact = v;
        } else {
            warnings.push(invalid_setting("compact", "布尔值", "标准"));
        }
    }
    if let Some(value) = body.get("zoom_percent") {
        match value
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .and_then(Zoom::new)
        {
            Some(v) => settings.zoom = v,
            None => warnings.push(invalid_setting(
                "zoom_percent",
                "90、100、110、125、150",
                "100%",
            )),
        }
    }
    if let Some(value) = body.get("auto_refresh") {
        match value
            .as_i64()
            .and_then(|seconds| i32::try_from(seconds).ok())
            .and_then(AutoRefresh::from_seconds)
        {
            Some(parsed) => settings.auto_refresh = parsed,
            None => warnings.push(invalid_setting(
                "auto_refresh",
                "5、15、30、60 或 0",
                "5 秒",
            )),
        }
    }
    if let Some(value) = body.get("usage_range") {
        match value.as_str().and_then(TimeRange::parse) {
            Some(parsed) => settings.usage_range = parsed,
            None => warnings.push(invalid_setting(
                "usage_range",
                "today、24h、7d、30d 或 all",
                "today",
            )),
        }
    }
    if let Some(value) = body.get("request_range") {
        match value.as_str().and_then(TimeRange::parse) {
            Some(parsed) => settings.request_range = parsed,
            None => warnings.push(invalid_setting(
                "request_range",
                "today、24h、7d、30d 或 all",
                "today",
            )),
        }
    }
    if let Some(value) = body.get("request_result") {
        match value.as_str().and_then(RequestResult::parse) {
            Some(parsed) => settings.request_result = parsed,
            None => warnings.push(invalid_setting(
                "request_result",
                "all、success、failed、truncated、client_disconnected、cancelled 或 unknown",
                "all",
            )),
        }
    }
    if let Some(value) = body.get("request_search") {
        match value.as_str() {
            Some(text) => settings.request_search = text.to_string(),
            None => warnings.push(invalid_setting("request_search", "字符串", "空")),
        }
    }
    if let Some(value) = body.get("log_range") {
        match value.as_str().and_then(LogRange::parse) {
            Some(parsed) => settings.log_range = parsed,
            None => warnings.push(invalid_setting(
                "log_range",
                "live、today、24h、7d、30d 或 all",
                "live",
            )),
        }
    }
    if let Some(value) = body.get("log_level") {
        match LogLevels::parse_value(value) {
            Some(parsed) => settings.log_level = parsed,
            None => warnings.push(invalid_setting(
                "log_level",
                "级别数组（error、warn、info、debug）或旧单值 all、info、warn、error、raw",
                "全部级别",
            )),
        }
    }
    if let Some(value) = body.get("log_keyword") {
        match value.as_str() {
            Some(text) => settings.log_keyword = text.to_string(),
            None => warnings.push(invalid_setting("log_keyword", "字符串", "空")),
        }
    }
    if let Some(value) = body.get("sidebar") {
        match value.as_str().and_then(SidebarMode::parse) {
            Some(parsed) => settings.sidebar = parsed,
            None => warnings.push(invalid_setting("sidebar", "expanded 或 icons", "expanded")),
        }
    }
    if let Some(value) = body.get("reduced_motion") {
        match value.as_str().and_then(MotionPreference::parse) {
            Some(parsed) => settings.reduced_motion = parsed,
            None => warnings.push(invalid_setting(
                "reduced_motion",
                "system 或 reduced",
                "system",
            )),
        }
    }
    if let Some(value) = body.get("reduce_transparency") {
        match value.as_bool() {
            Some(parsed) => settings.reduce_transparency = parsed,
            None => warnings.push(invalid_setting("reduce_transparency", "布尔值", "false")),
        }
    }
    if let Some(value) = body.get("accent") {
        match value.as_str().and_then(AccentMode::parse) {
            Some(parsed) => settings.accent = parsed,
            None => warnings.push(invalid_setting("accent", "unified 或 system", "unified")),
        }
    }
    parse_look(body, &mut settings.look, &mut warnings);
    if let Some(raw) = body.get("gateway_limits") {
        match serde_json::from_value::<um_gateway::config::DesktopLimits>(raw.clone()) {
            Ok(limits) if limits.validate().is_ok() => settings.gateway_limits = limits,
            _ => warnings.push("gateway_limits 参数无效，已使用默认值".into()),
        }
    }
    if let Some(raw) = body.get("auto_recovery") {
        match raw.as_bool() {
            Some(v) => settings.disable_recovery = !v,
            None => warnings.push("auto_recovery 必须为布尔值".into()),
        }
    }
    if let Some(values) = body.get("notifications") {
        if !values.is_object() {
            warnings.push("通知设置无效，已用默认值".into());
        }
        for (index, (key, _, _)) in NOTICES.iter().enumerate() {
            if let Some(value) = values.get(*key) {
                if let Some(enabled) = value.as_bool() {
                    settings.notifications.0[index] = enabled;
                } else {
                    warnings.push(format!("通知选项 {key} 无效，已用默认值"));
                }
            }
        }
    }
    if let Some(value) = body.get("launch_at_login") {
        match value.as_bool() {
            Some(parsed) => settings.launch_at_login = parsed,
            None => warnings.push(invalid_setting("launch_at_login", "布尔值", "false")),
        }
    }
    if let Some(value) = body.get("export_dir") {
        match value.as_str().filter(|text| !text.trim().is_empty()) {
            Some(text) => settings.export_dir = Some(PathBuf::from(text)),
            None => warnings.push(invalid_setting(
                "export_dir",
                "非空路径字符串",
                "默认导出目录",
            )),
        }
    }
    if let Some(value) = body.get("request_chart_collapsed") {
        match value.as_bool() {
            Some(parsed) => settings.request_chart_collapsed = Some(parsed),
            None => warnings.push(invalid_setting(
                "request_chart_collapsed",
                "布尔值",
                "默认展开",
            )),
        }
    }

    (settings, warnings)
}

fn invalid_setting(field: &str, expected: &str, default: &str) -> String {
    format!("配置 {field} 无效（需要 {expected}），已使用默认值 {default}")
}

fn parse_look(body: &Value, look: &mut Look, warnings: &mut Vec<String>) {
    let Some(value) = body.get("look") else {
        return;
    };
    let Some(values) = value.as_object() else {
        warnings.push(invalid_setting("look", "对象", "默认外观"));
        return;
    };
    if let Some(value) = values.get("dark") {
        match value.as_str().and_then(DarkStyle::parse) {
            Some(parsed) => look.dark = parsed,
            None => warnings.push(invalid_setting("look.dark", "gray 或 black", "gray")),
        }
    }
    if let Some(value) = values.get("material") {
        match value.as_str().and_then(Material::parse) {
            Some(parsed) => look.material = parsed,
            None => warnings.push(invalid_setting(
                "look.material",
                "mica、mica_alt、acrylic 或 solid",
                "mica",
            )),
        }
    }
    if let Some(value) = values.get("tint") {
        match value.as_str().and_then(BackgroundTint::parse) {
            Some(parsed) => look.tint = parsed,
            None => warnings.push(invalid_setting(
                "look.tint",
                "default、accent、paper、white 或 #RRGGBB",
                "default",
            )),
        }
    }
    if let Some(value) = values.get("accent_rgb") {
        match value {
            Value::Null => look.accent_rgb = None,
            Value::String(text) => match parse_rgb(text) {
                Some(rgb) => look.accent_rgb = Some(rgb),
                None => warnings.push(invalid_setting(
                    "look.accent_rgb",
                    "#RRGGBB 或 null",
                    "默认",
                )),
            },
            _ => warnings.push(invalid_setting(
                "look.accent_rgb",
                "#RRGGBB 或 null",
                "默认",
            )),
        }
    }
    if let Some(value) = values.get("image") {
        match value {
            Value::Null => look.image = None,
            Value::String(text) if !text.is_empty() && is_local_absolute_path(Path::new(text)) => {
                look.image = Some(PathBuf::from(text));
            }
            _ => warnings.push(invalid_setting(
                "look.image",
                "本地绝对路径或 null",
                "未设置",
            )),
        }
    }
    if let Some(value) = values.get("image_opacity") {
        match value.as_u64().and_then(|value| u8::try_from(value).ok()) {
            Some(opacity) if opacity <= 100 => look.image_opacity = opacity,
            _ => warnings.push(invalid_setting("look.image_opacity", "0-100 的整数", "18")),
        }
    }
}

pub fn load_from(path: &Path) -> LoadOutcome {
    load_from_with_warnings(path).0
}

/// Loads the document and keeps the reasons for invalid page settings so the
/// status line can say which values fell back to their defaults.
pub fn load_from_with_warnings(path: &Path) -> (LoadOutcome, Vec<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => match parse_config_with_warnings(&text) {
            Ok((config, warnings)) => (LoadOutcome::Loaded(config), warnings),
            Err(error) => (LoadOutcome::Invalid(error), Vec::new()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            (LoadOutcome::Missing, Vec::new())
        }
        Err(error) => (
            LoadOutcome::Invalid(format!("读取配置失败：{error}")),
            Vec::new(),
        ),
    }
}

/// 保留无法读取或只能部分恢复的原始配置，避免下一次普通操作把默认值写回原件。
pub fn write_blocker(path: &Path) -> Option<String> {
    let (outcome, warnings) = load_from_with_warnings(path);
    let reason = match outcome {
        LoadOutcome::Invalid(reason) => reason,
        LoadOutcome::Loaded(_) if !warnings.is_empty() => warnings.join("。"),
        _ => return None,
    };
    Some(format!(
        "配置不可用，未覆盖原文件。请检查 {} 后重启。{reason}",
        path.display()
    ))
}

/// Writes the settings atomically and reduces the file ACL to the current user.
///
/// The temp file is hardened before the rename so the final path never exists with
/// the inherited profile ACL. A failed hardening removes the temp file and reports
/// the error instead of leaving a half-protected config behind.
pub fn save_to(path: &Path, config: &DesktopConfig) -> Result<(), String> {
    config.settings.gateway_limits.validate()?;
    config.retention.validate()?;
    config.settings.look.validate()?;
    if config.model_api_port == 0 {
        return Err("端口必须在 1-65535".to_string());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "配置路径没有父目录".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| format!("创建配置目录失败：{error}"))?;
    let settings = &config.settings;
    let mut body = json!({
        "version": CONFIG_VERSION,
        "model_api_port": config.model_api_port,
        "intro_dismissed": config.intro_dismissed,
        "tray_hint_seen": config.tray_hint_seen,
        "theme": config.theme.key(),
        "auto_refresh": settings.auto_refresh.seconds(),
        "compact":settings.compact,
        "zoom_percent":settings.zoom.percent(),
        "usage_range": settings.usage_range.key(),
        "request_range": settings.request_range.key(),
        "request_result": settings.request_result.key(),
        "request_search": settings.request_search,
        "log_range": settings.log_range.key(),
        "log_level": settings.log_level.keys(),
        "log_keyword": settings.log_keyword,
        "sidebar": settings.sidebar.key(),
        "reduced_motion": settings.reduced_motion.key(),
        "reduce_transparency": settings.reduce_transparency,
        "accent": settings.accent.key(),
        "look": {
            "dark": settings.look.dark.key(),
            "material": settings.look.material.key(),
            "tint": settings.look.tint.storage(),
            "image_opacity": settings.look.image_opacity,
        },
        "notifications":settings.notifications.json(),
        "gateway_limits":settings.gateway_limits,
        "auto_recovery":!settings.disable_recovery,
        "launch_at_login": settings.launch_at_login,
        "retention": retention_values(&config.retention),
    });
    if let Some(dir) = &settings.export_dir {
        body["export_dir"] = json!(dir.to_string_lossy());
    }
    // Preserve the distinction between the default and a manual expansion.
    if let Some(collapsed) = settings.request_chart_collapsed {
        body["request_chart_collapsed"] = json!(collapsed);
    }
    if let Some(rgb) = settings.look.accent_rgb {
        body["look"]["accent_rgb"] = json!(format_rgb(rgb));
    }
    if let Some(image) = &settings.look.image {
        body["look"]["image"] = json!(image.to_string_lossy());
    }
    let text =
        serde_json::to_string_pretty(&body).map_err(|error| format!("序列化配置失败：{error}"))?;
    use std::io::Write;
    if let Some(reason) = write_blocker(path) {
        return Err(reason);
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".desktop-")
        .tempfile_in(parent)
        .map_err(|error| format!("创建临时配置失败：{error}"))?;
    harden_private_file(temp.path())?;
    writeln!(temp, "{text}")
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|error| format!("写入临时配置失败：{error}"))?;
    temp.persist(path)
        .map_err(|error| format!("替换配置文件失败：{}", error.error))?;
    Ok(())
}

/// Applies a theme choice to the in-memory config first, then persists it.
///
/// The window switches even when the disk write fails, so the in-memory mode is
/// updated before the save. The error carries the status-row text for that case.
pub fn apply_theme(
    path: Option<&Path>,
    config: &mut DesktopConfig,
    theme: ThemeMode,
) -> Result<(), String> {
    config.theme = theme;
    persist(path, config, "主题已切换")
}

/// Applies a sidebar choice to the in-memory config first, then persists it.
pub fn apply_sidebar(
    path: Option<&Path>,
    config: &mut DesktopConfig,
    mode: SidebarMode,
) -> Result<(), String> {
    config.settings.sidebar = mode;
    persist(path, config, "外观设置已更新")
}

/// Applies a motion preference to the in-memory config first, then persists it.
pub fn apply_motion(
    path: Option<&Path>,
    config: &mut DesktopConfig,
    preference: MotionPreference,
) -> Result<(), String> {
    config.settings.reduced_motion = preference;
    persist(path, config, "外观设置已更新")
}

/// Applies the reduced-transparency choice to the in-memory config first, then
/// persists it.
pub fn apply_reduce_transparency(
    path: Option<&Path>,
    config: &mut DesktopConfig,
    reduce: bool,
) -> Result<(), String> {
    config.settings.reduce_transparency = reduce;
    persist(path, config, "外观设置已更新")
}

/// Applies an accent choice to the in-memory config first, then persists it.
pub fn apply_accent(
    path: Option<&Path>,
    config: &mut DesktopConfig,
    accent: AccentMode,
) -> Result<(), String> {
    config.settings.accent = accent;
    persist(path, config, "强调色已切换")
}

/// Applies the Windows-login autostart choice to the in-memory config first,
/// then persists it.
pub fn apply_launch_at_login(
    path: Option<&Path>,
    config: &mut DesktopConfig,
    enabled: bool,
) -> Result<(), String> {
    config.settings.launch_at_login = enabled;
    persist(path, config, "开机自启设置已更新")
}

/// Applies the export directory to the in-memory config first, then persists it.
pub fn apply_export_dir(
    path: Option<&Path>,
    config: &mut DesktopConfig,
    export_dir: Option<PathBuf>,
) -> Result<(), String> {
    config.settings.export_dir = export_dir;
    persist(path, config, "导出目录已更新")
}

pub(crate) fn export_directory(config: &DesktopConfig, instance_dir: &Path) -> PathBuf {
    config
        .settings
        .export_dir
        .clone()
        .unwrap_or_else(|| instance_dir.join("exports"))
}

/// The CSV export path: the configured directory, or
/// `<instance_dir>/exports/usage.csv`.
pub fn usage_export_path(config: &DesktopConfig, instance_dir: &Path) -> PathBuf {
    export_directory(config, instance_dir).join("usage.csv")
}

fn persist(path: Option<&Path>, config: &DesktopConfig, applied: &str) -> Result<(), String> {
    let Some(path) = path else {
        return Err(format!("{applied}，但保存失败：无法定位配置文件"));
    };
    save_to(path, config).map_err(|error| format!("{applied}，但保存失败：{error}"))
}

#[cfg(unix)]
pub(crate) fn harden_private_file(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("设置配置文件权限失败：{error}"))
}

#[cfg(windows)]
pub(crate) fn harden_private_file(path: &Path) -> Result<(), String> {
    windows_acl::harden_to_current_user(path)
}

#[cfg(windows)]
mod windows_acl {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE};
    use windows::Win32::Security::Authorization::{SetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        AddAccessAllowedAce, GetTokenInformation, InitializeAcl, TokenUser, ACL, ACL_REVISION,
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    pub fn harden_to_current_user(path: &std::path::Path) -> Result<(), String> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
                .map_err(|error| format!("读取当前用户令牌失败：{error}"))?;

            let mut size = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
            if size == 0 {
                let _ = CloseHandle(token);
                return Err("当前用户令牌大小不可用".to_string());
            }
            let mut token_buffer = vec![0u8; size as usize];
            let token_info = GetTokenInformation(
                token,
                TokenUser,
                Some(token_buffer.as_mut_ptr() as *mut c_void),
                size,
                &mut size,
            );
            let _ = CloseHandle(token);
            token_info.map_err(|error| format!("读取当前用户 SID 失败：{error}"))?;
            let sid: PSID = (*token_buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;

            let mut acl_buffer = vec![0u8; 1024];
            let acl = acl_buffer.as_mut_ptr().cast::<ACL>();
            InitializeAcl(acl, acl_buffer.len() as u32, ACL_REVISION)
                .map_err(|error| format!("初始化 ACL 失败：{error}"))?;
            AddAccessAllowedAce(acl, ACL_REVISION, FILE_ALL_ACCESS.0, sid)
                .map_err(|error| format!("添加当前用户 ACE 失败：{error}"))?;

            let result = SetNamedSecurityInfoW(
                PCWSTR(wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            );
            if result != ERROR_SUCCESS {
                return Err(format!("设置配置文件 ACL 失败：{result:?}"));
            }
        }
        Ok(())
    }
}
