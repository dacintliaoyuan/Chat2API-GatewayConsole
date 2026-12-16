//! Portable JSON migration for ordinary desktop preferences.
//!
//! The migration document is an explicit allowlist. Account credentials, API keys,
//! browser sessions, capture switches and operating-system state are never read by
//! this module. Import validation is strict so a damaged document cannot partially
//! change the live configuration.

use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::config::{
    self, AutoRefresh, BackgroundTint, DarkStyle, DesktopConfig, LogLevels, LogRange, Material,
    RequestResult, Settings, ThemeMode, TimeRange, Zoom,
};

pub const FORMAT: &str = "chat2api.desktop-settings";
pub const VERSION: u64 = 1;
pub const MAX_IMPORT_BYTES: u64 = 1024 * 1024;

const TOP_LEVEL_FIELDS: &[&str] = &["format", "version", "settings"];
const SETTINGS_FIELDS: &[&str] = &[
    "model_api_port",
    "theme",
    "compact",
    "zoom_percent",
    "auto_refresh",
    "usage_range",
    "request_range",
    "request_result",
    "log_range",
    "log_level",
    "sidebar",
    "reduced_motion",
    "reduce_transparency",
    "accent",
    "look",
    "notifications",
    "gateway_limits",
    "retention",
    "auto_recovery",
    "request_chart_collapsed",
];

/// One actual value difference shown before an import is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub field: String,
    pub current: String,
    pub imported: String,
}

/// A validated import waiting for explicit user confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub base: DesktopConfig,
    pub candidate: DesktopConfig,
    pub changes: Vec<Change>,
}

impl Preview {
    pub fn is_stale(&self, current: &DesktopConfig) -> bool {
        current != &self.base
    }
}

/// A failed apply or rollback, with every rollback step that also failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyError {
    pub message: String,
    pub rollback_errors: Vec<String>,
}

/// The configuration transition completed by [`apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub previous: DesktopConfig,
    pub current: DesktopConfig,
}

impl ApplyError {
    fn without_rollback(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            rollback_errors: Vec::new(),
        }
    }
}

pub fn export_json(config: &DesktopConfig) -> Result<String, String> {
    config.settings.look.validate()?;
    let document = json!({
        "format": FORMAT,
        "version": VERSION,
        "settings": exported_settings(config),
    });
    serde_json::to_string_pretty(&document)
        .map(|text| format!("{text}\n"))
        .map_err(|error| format!("序列化设置失败：{error}"))
}

/// Writes a new export without replacing any existing file.
///
/// `path` is a requested name. On collision, a numeric suffix is added and the
/// actual path is returned. JSON and CSV use the same no-clobber writer.
pub fn export_to(path: &Path, config: &DesktopConfig) -> Result<PathBuf, String> {
    export_to_with_cancel(path, config, &crate::usage::ExportCancel::default())
        .map_err(|error| error.to_string())
}

pub fn export_to_with_cancel(
    path: &Path,
    config: &DesktopConfig,
    cancel: &crate::usage::ExportCancel,
) -> Result<PathBuf, crate::usage::ExportError> {
    if cancel.is_cancelled() {
        return Err(crate::usage::ExportError::Cancelled);
    }
    let text = export_json(config).map_err(crate::usage::ExportError::Write)?;
    cancel.report(1);
    crate::usage::write_export_with_cancel(path, text.as_bytes(), cancel)
}

pub fn preview_file(path: &Path, current: &DesktopConfig) -> Result<Preview, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("读取设置导入失败：{error}"))?;
    let size = file
        .metadata()
        .map_err(|error| format!("读取设置导入失败：{error}"))?
        .len();
    if size > MAX_IMPORT_BYTES {
        return Err(format!("设置文件超过 {} KiB 上限", MAX_IMPORT_BYTES / 1024));
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("读取设置导入失败：{error}"))?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err(format!("设置文件超过 {} KiB 上限", MAX_IMPORT_BYTES / 1024));
    }
    let text =
        String::from_utf8(bytes).map_err(|error| format!("设置文件不是有效 UTF-8：{error}"))?;
    preview_text(&text, current)
}

pub fn preview_text(text: &str, current: &DesktopConfig) -> Result<Preview, String> {
    let document: Value =
        serde_json::from_str(text).map_err(|error| format!("设置文件不是有效 JSON：{error}"))?;
    let root = document
        .as_object()
        .ok_or_else(|| "设置文件顶层必须是 JSON 对象".to_string())?;
    reject_unknown(root, TOP_LEVEL_FIELDS, "顶层")?;

    let format = root
        .get("format")
        .and_then(Value::as_str)
        .ok_or_else(|| "设置文件缺少字符串字段 format".to_string())?;
    if format != FORMAT {
        return Err(format!("设置文件格式不匹配，需要 {FORMAT}"));
    }
    let version = root
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| "设置文件缺少整数字段 version".to_string())?;
    if version != VERSION {
        return Err(format!(
            "设置文件版本不受支持：需要 {VERSION}，实际 {version}"
        ));
    }
    let settings = root
        .get("settings")
        .and_then(Value::as_object)
        .ok_or_else(|| "设置文件缺少对象字段 settings".to_string())?;
    reject_unknown(settings, SETTINGS_FIELDS, "settings")?;

    let candidate = parse_settings(settings, current)?;
    let changes = differences(current, &candidate);
    Ok(Preview {
        base: current.clone(),
        candidate,
        changes,
    })
}

/// Applies a preview only after its port change passed the caller's protection
/// seam.
///
/// `switch_port(from, to)` must use the normal gateway switch path, including
/// port-conflict checks and in-flight request protection. A successful switch must
/// leave the gateway on `to`; an error must leave it on `from`. `save` persists a
/// complete desktop configuration. If either callback fails, this function restores
/// the previous port and configuration before returning [`ApplyError`].
pub fn apply<Save, Switch>(
    preview: &Preview,
    current: &DesktopConfig,
    mut save: Save,
    mut switch_port: Switch,
) -> Result<Applied, ApplyError>
where
    Save: FnMut(&DesktopConfig) -> Result<(), String>,
    Switch: FnMut(u16, u16) -> Result<(), String>,
{
    if preview.is_stale(current) {
        return Err(ApplyError::without_rollback(
            "设置预览已过期，请重新读取导入文件",
        ));
    }
    if &preview.candidate == current {
        return Ok(Applied {
            previous: current.clone(),
            current: current.clone(),
        });
    }

    let from = current.model_api_port;
    let to = preview.candidate.model_api_port;
    if from != to {
        if let Err(error) = switch_port(from, to) {
            let mut rollback_errors = Vec::new();
            if let Err(rollback) = save(current) {
                rollback_errors.push(format!("恢复原配置失败：{rollback}"));
            }
            return Err(ApplyError {
                message: format!("切换模型 API 端口失败：{error}"),
                rollback_errors,
            });
        }
    }

    if let Err(error) = save(&preview.candidate) {
        let mut rollback_errors = Vec::new();
        if from != to {
            if let Err(rollback) = switch_port(to, from) {
                rollback_errors.push(format!("恢复原端口失败：{rollback}"));
            }
        }
        if let Err(rollback) = save(current) {
            rollback_errors.push(format!("恢复原配置失败：{rollback}"));
        }
        return Err(ApplyError {
            message: format!("保存导入设置失败：{error}"),
            rollback_errors,
        });
    }

    Ok(Applied {
        previous: current.clone(),
        current: preview.candidate.clone(),
    })
}

/// Explicitly reverses a completed [`apply`] using the same port and save seams.
pub fn rollback<Save, Switch>(
    applied: &Applied,
    current: &DesktopConfig,
    mut save: Save,
    mut switch_port: Switch,
) -> Result<DesktopConfig, ApplyError>
where
    Save: FnMut(&DesktopConfig) -> Result<(), String>,
    Switch: FnMut(u16, u16) -> Result<(), String>,
{
    if current != &applied.current {
        return Err(ApplyError::without_rollback(
            "当前配置已变化，不能回滚旧的导入结果",
        ));
    }
    let from = applied.current.model_api_port;
    let to = applied.previous.model_api_port;
    if from != to {
        if let Err(error) = switch_port(from, to) {
            let mut rollback_errors = Vec::new();
            if let Err(rollback) = save(current) {
                rollback_errors.push(format!("保持导入配置失败：{rollback}"));
            }
            return Err(ApplyError {
                message: format!("回滚模型 API 端口失败：{error}"),
                rollback_errors,
            });
        }
    }
    if let Err(error) = save(&applied.previous) {
        let mut rollback_errors = Vec::new();
        if from != to {
            if let Err(rollback) = switch_port(to, from) {
                rollback_errors.push(format!("恢复导入端口失败：{rollback}"));
            }
        }
        if let Err(rollback) = save(current) {
            rollback_errors.push(format!("恢复导入配置失败：{rollback}"));
        }
        return Err(ApplyError {
            message: format!("保存回滚设置失败：{error}"),
            rollback_errors,
        });
    }
    Ok(applied.previous.clone())
}

fn exported_settings(config: &DesktopConfig) -> Value {
    let settings = &config.settings;
    let look = &settings.look;
    json!({
        "model_api_port": config.model_api_port,
        "theme": config.theme.key(),
        "compact": settings.compact,
        "zoom_percent": settings.zoom.percent(),
        "auto_refresh": settings.auto_refresh.seconds(),
        "usage_range": settings.usage_range.key(),
        "request_range": settings.request_range.key(),
        "request_result": settings.request_result.key(),
        "log_range": settings.log_range.key(),
        "log_level": settings.log_level.keys(),
        "sidebar": settings.sidebar.key(),
        "reduced_motion": settings.reduced_motion.key(),
        "reduce_transparency": settings.reduce_transparency,
        "accent": settings.accent.key(),
        "look": {
            "dark": look.dark.key(),
            "material": look.material.key(),
            "tint": look.tint.storage(),
            "accent_rgb": look.accent_rgb.map(config::format_rgb),
            "image_opacity": look.image_opacity,
        },
        "notifications": notification_values(settings),
        "gateway_limits": settings.gateway_limits,
        "auto_recovery": !settings.disable_recovery,
        "retention": config::retention_values(&config.retention),
        "request_chart_collapsed": settings.request_chart_collapsed,
    })
}

fn parse_settings(
    body: &Map<String, Value>,
    current: &DesktopConfig,
) -> Result<DesktopConfig, String> {
    let mut candidate = current.clone();
    let settings = &mut candidate.settings;

    if let Some(value) = body.get("model_api_port") {
        let port = value
            .as_u64()
            .filter(|port| (1..=u16::MAX as u64).contains(port))
            .ok_or_else(|| "settings.model_api_port 必须是 1-65535 的整数".to_string())?;
        if crate::gateway::desktop_port_reserved(port as u16) {
            return Err(format!("端口 {port} 是保留端口，请选用其他本机端口"));
        }
        candidate.model_api_port = port as u16;
    }
    if let Some(value) = body.get("theme") {
        candidate.theme = match string(value, "settings.theme")? {
            "system" => ThemeMode::System,
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => return Err("主题必须为跟随系统、浅色或深色".into()),
        };
    }
    if let Some(value) = body.get("compact") {
        settings.compact = boolean(value, "settings.compact")?;
    }
    if let Some(value) = body.get("zoom_percent") {
        let percent = value
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .and_then(Zoom::new)
            .ok_or_else(|| "settings.zoom_percent 必须是 90、100、110、125、150".to_string())?;
        settings.zoom = percent;
    }
    if let Some(value) = body.get("auto_refresh") {
        let seconds = value
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .ok_or_else(|| "settings.auto_refresh 必须是整数".to_string())?;
        settings.auto_refresh = AutoRefresh::from_seconds(seconds)
            .ok_or_else(|| "settings.auto_refresh 必须是 0、5、15、30 或 60".to_string())?;
    }
    if let Some(value) = body.get("usage_range") {
        settings.usage_range = parse_time_range(value, "settings.usage_range")?;
    }
    if let Some(value) = body.get("request_range") {
        settings.request_range = parse_time_range(value, "settings.request_range")?;
    }
    if let Some(value) = body.get("request_result") {
        settings.request_result = RequestResult::parse(string(value, "settings.request_result")?)
            .ok_or_else(|| "settings.request_result 取值无效".to_string())?;
    }
    if let Some(value) = body.get("log_range") {
        settings.log_range = LogRange::parse(string(value, "settings.log_range")?)
            .ok_or_else(|| "settings.log_range 取值无效".to_string())?;
    }
    if let Some(value) = body.get("log_level") {
        settings.log_level = LogLevels::parse_value(value)
            .ok_or_else(|| "settings.log_level 必须是级别数组或兼容单值".to_string())?;
    }
    if let Some(value) = body.get("sidebar") {
        settings.sidebar = config::SidebarMode::parse(string(value, "settings.sidebar")?)
            .ok_or_else(|| "settings.sidebar 取值无效".to_string())?;
    }
    if let Some(value) = body.get("reduced_motion") {
        settings.reduced_motion =
            config::MotionPreference::parse(string(value, "settings.reduced_motion")?)
                .ok_or_else(|| "settings.reduced_motion 取值无效".to_string())?;
    }
    if let Some(value) = body.get("reduce_transparency") {
        settings.reduce_transparency = boolean(value, "settings.reduce_transparency")?;
    }
    if let Some(value) = body.get("accent") {
        settings.accent = config::AccentMode::parse(string(value, "settings.accent")?)
            .ok_or_else(|| "settings.accent 取值无效".to_string())?;
    }
    if let Some(value) = body.get("look") {
        parse_look(value, settings)?;
    }
    if let Some(value) = body.get("notifications") {
        parse_notifications(value, settings)?;
    }
    if let Some(value) = body.get("gateway_limits") {
        let limits: um_gateway::config::DesktopLimits = serde_json::from_value(value.clone())
            .map_err(|_| "网关限制包含无效字段或类型".to_string())?;
        limits
            .validate()
            .map_err(|error| format!("settings.gateway_limits 无效：{error}"))?;
        settings.gateway_limits = limits;
    }
    if let Some(value) = body.get("retention") {
        let values = value.as_object().ok_or("数据保留期限必须是对象")?;
        let known = config::retention_values(&current.retention);
        if values.keys().any(|key| known.get(key).is_none()) {
            return Err("数据保留包含不支持的设置项".into());
        }
        let (updated, warnings) =
            config::parse_retention(&json!({"retention": value}), current.retention.clone());
        if !warnings.is_empty() {
            return Err("保留天数须为 1–3650 或长期（null），临时正文须为 1–720 小时".into());
        }
        candidate.retention = updated;
    }
    if let Some(value) = body.get("auto_recovery") {
        settings.disable_recovery = !boolean(value, "settings.auto_recovery")?;
    }
    if let Some(value) = body.get("request_chart_collapsed") {
        settings.request_chart_collapsed = match value {
            Value::Null => None,
            Value::Bool(value) => Some(*value),
            _ => return Err("settings.request_chart_collapsed 必须是布尔值或 null".to_string()),
        };
    }
    Ok(candidate)
}

fn parse_notifications(value: &Value, settings: &mut Settings) -> Result<(), String> {
    let values = value
        .as_object()
        .ok_or_else(|| "settings.notifications 必须是对象".to_string())?;
    let allowed: Vec<&str> = config::NOTICES.iter().map(|entry| entry.0).collect();
    reject_unknown(values, &allowed, "settings.notifications")?;
    for (index, (key, _, _)) in config::NOTICES.iter().enumerate() {
        if let Some(value) = values.get(*key) {
            settings.notifications.0[index] =
                boolean(value, &format!("settings.notifications.{key}"))?;
        }
    }
    Ok(())
}

fn parse_look(value: &Value, settings: &mut Settings) -> Result<(), String> {
    let values = value
        .as_object()
        .ok_or_else(|| "settings.look 必须是对象".to_string())?;
    const LOOK_FIELDS: &[&str] = &["dark", "material", "tint", "accent_rgb", "image_opacity"];
    reject_unknown(values, LOOK_FIELDS, "settings.look")?;
    if let Some(value) = values.get("dark") {
        settings.look.dark = DarkStyle::parse(string(value, "settings.look.dark")?)
            .ok_or_else(|| "settings.look.dark 取值无效".to_string())?;
    }
    if let Some(value) = values.get("material") {
        settings.look.material = Material::parse(string(value, "settings.look.material")?)
            .ok_or_else(|| "settings.look.material 取值无效".to_string())?;
    }
    if let Some(value) = values.get("tint") {
        settings.look.tint = BackgroundTint::parse(string(value, "settings.look.tint")?)
            .ok_or_else(|| "settings.look.tint 取值无效".to_string())?;
    }
    if let Some(value) = values.get("accent_rgb") {
        settings.look.accent_rgb = match value {
            Value::Null => None,
            Value::String(text) => Some(
                config::parse_rgb(text)
                    .ok_or_else(|| "settings.look.accent_rgb 必须是 #RRGGBB 或 null".to_string())?,
            ),
            _ => {
                return Err("settings.look.accent_rgb 必须是 #RRGGBB 或 null".to_string());
            }
        };
    }
    if let Some(value) = values.get("image_opacity") {
        let opacity = value
            .as_u64()
            .and_then(|value| u8::try_from(value).ok())
            .filter(|opacity| *opacity <= 100)
            .ok_or_else(|| "settings.look.image_opacity 必须是 0-100 的整数".to_string())?;
        settings.look.image_opacity = opacity;
    }
    Ok(())
}

fn parse_time_range(value: &Value, field: &str) -> Result<TimeRange, String> {
    TimeRange::parse(string(value, field)?).ok_or_else(|| format!("{field} 取值无效"))
}

fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("{field} 必须是字符串"))
}

fn boolean(value: &Value, field: &str) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("{field} 必须是布尔值"))
}

fn reject_unknown(
    object: &Map<String, Value>,
    allowed: &[&str],
    context: &str,
) -> Result<(), String> {
    if object
        .keys()
        .any(|field| !allowed.contains(&field.as_str()))
    {
        return Err(format!("{context} 包含不支持的字段"));
    }
    Ok(())
}

fn differences(current: &DesktopConfig, candidate: &DesktopConfig) -> Vec<Change> {
    let mut changes = Vec::new();
    let mut push = |field: &str, current: String, imported: String| {
        if current != imported {
            changes.push(Change {
                field: field.to_string(),
                current,
                imported,
            });
        }
    };
    push(
        "模型 API 端口",
        current.model_api_port.to_string(),
        candidate.model_api_port.to_string(),
    );
    push(
        "控制台主题",
        format_theme(current.theme),
        format_theme(candidate.theme),
    );
    push(
        "信息密度",
        if current.settings.compact {
            "紧凑"
        } else {
            "标准"
        }
        .to_string(),
        if candidate.settings.compact {
            "紧凑"
        } else {
            "标准"
        }
        .to_string(),
    );
    push(
        "界面缩放",
        format!("{}%", current.settings.zoom.percent()),
        format!("{}%", candidate.settings.zoom.percent()),
    );
    push(
        "自动刷新",
        format_auto_refresh(current.settings.auto_refresh),
        format_auto_refresh(candidate.settings.auto_refresh),
    );
    for (label, current, candidate) in [
        (
            "用量范围",
            current.settings.usage_range,
            candidate.settings.usage_range,
        ),
        (
            "请求范围",
            current.settings.request_range,
            candidate.settings.request_range,
        ),
    ] {
        push(
            label,
            format_time_range(current),
            format_time_range(candidate),
        );
    }
    push(
        "请求结果",
        format_request_result(current.settings.request_result),
        format_request_result(candidate.settings.request_result),
    );
    push(
        "日志范围",
        format_log_range(current.settings.log_range),
        format_log_range(candidate.settings.log_range),
    );
    push(
        "日志级别",
        format_log_levels(current.settings.log_level),
        format_log_levels(candidate.settings.log_level),
    );
    push(
        "侧栏默认",
        format_sidebar(current.settings.sidebar),
        format_sidebar(candidate.settings.sidebar),
    );
    push(
        "减少动画",
        format_motion(current.settings.reduced_motion),
        format_motion(candidate.settings.reduced_motion),
    );
    push(
        "降低透明",
        format_switch(current.settings.reduce_transparency),
        format_switch(candidate.settings.reduce_transparency),
    );
    push(
        "强调色",
        format_accent(current.settings.accent),
        format_accent(candidate.settings.accent),
    );
    push(
        "深色风格",
        format_dark_style(current.settings.look.dark),
        format_dark_style(candidate.settings.look.dark),
    );
    push(
        "窗口材质",
        format_material(current.settings.look.material),
        format_material(candidate.settings.look.material),
    );
    push(
        "背景色调",
        format_tint(current.settings.look.tint),
        format_tint(candidate.settings.look.tint),
    );
    push(
        "强调色值",
        format_accent_rgb(current.settings.look.accent_rgb),
        format_accent_rgb(candidate.settings.look.accent_rgb),
    );
    push(
        "图片透明度",
        format!("{}%", current.settings.look.image_opacity),
        format!("{}%", candidate.settings.look.image_opacity),
    );
    for (index, (key, label, _)) in config::NOTICES.iter().enumerate() {
        push(
            label,
            format_bool(current.settings.notifications.0[index]),
            format_bool(candidate.settings.notifications.0[index]),
        );
        let _ = key;
    }
    let before = &current.retention;
    let after = &candidate.retention;
    let days = |value: Option<u32>| value.map_or_else(|| "长期".into(), |n| format!("{n} 天"));
    for (label, from, to) in [
        (
            "用量账本",
            before.usage_ledger_days,
            after.usage_ledger_days,
        ),
        (
            "请求元数据",
            before.request_metadata_days,
            after.request_metadata_days,
        ),
        (
            "模型测试历史",
            before.model_test_history_days,
            after.model_test_history_days,
        ),
        ("运行日志", before.runtime_log_days, after.runtime_log_days),
        ("登录轮次", before.login_round_days, after.login_round_days),
    ] {
        push(&format!("{label}保留期限"), days(from), days(to));
    }
    push(
        "临时正文保留期限",
        format!("{} 小时", before.content_capture_hours),
        format!("{} 小时", after.content_capture_hours),
    );
    let current_limits = current.settings.gateway_limits;
    let imported_limits = candidate.settings.gateway_limits;
    push(
        "网关最大并发",
        current_limits.concurrency.to_string(),
        imported_limits.concurrency.to_string(),
    );
    push(
        "网关排队上限",
        current_limits.queue.to_string(),
        imported_limits.queue.to_string(),
    );
    push(
        "网关首字超时",
        current_limits.first.to_string(),
        imported_limits.first.to_string(),
    );
    push(
        "网关流式空闲超时",
        current_limits.silence.to_string(),
        imported_limits.silence.to_string(),
    );
    push(
        "网关请求总超时",
        current_limits.total.to_string(),
        imported_limits.total.to_string(),
    );
    push(
        "异常退出后恢复",
        format_switch(!current.settings.disable_recovery),
        format_switch(!candidate.settings.disable_recovery),
    );
    push(
        "请求趋势图",
        format_chart(current.settings.request_chart_collapsed),
        format_chart(candidate.settings.request_chart_collapsed),
    );
    changes
}

fn format_bool(value: bool) -> String {
    if value { "开" } else { "关" }.to_string()
}

fn format_switch(value: bool) -> String {
    if value { "开启" } else { "关闭" }.to_string()
}

fn format_theme(value: ThemeMode) -> String {
    match value {
        ThemeMode::System => "跟随系统",
        ThemeMode::Light => "浅色",
        ThemeMode::Dark => "深色",
    }
    .to_string()
}

fn format_sidebar(value: config::SidebarMode) -> String {
    match value {
        config::SidebarMode::Expanded => "展开",
        config::SidebarMode::IconsOnly => "仅图标",
    }
    .to_string()
}

fn format_motion(value: config::MotionPreference) -> String {
    match value {
        config::MotionPreference::System => "跟随系统",
        config::MotionPreference::Reduced => "减少动画",
    }
    .to_string()
}

fn format_accent(value: config::AccentMode) -> String {
    match value {
        config::AccentMode::Unified => "统一克制色",
        config::AccentMode::System => "跟随 Windows",
    }
    .to_string()
}

fn format_dark_style(value: DarkStyle) -> String {
    match value {
        DarkStyle::Gray => "深灰",
        DarkStyle::Black => "纯黑",
    }
    .to_string()
}

fn format_material(value: Material) -> String {
    match value {
        Material::Mica => "Mica 云母",
        Material::MicaAlt => "Mica Alt",
        Material::Acrylic => "亚克力",
        Material::Solid => "纯色",
    }
    .to_string()
}

fn format_tint(value: BackgroundTint) -> String {
    match value {
        BackgroundTint::Default => "默认".to_string(),
        BackgroundTint::Accent => "强调色".to_string(),
        BackgroundTint::Paper => "纸色".to_string(),
        BackgroundTint::White => "白色".to_string(),
        BackgroundTint::Color(rgb) => config::format_rgb(rgb),
    }
}

fn format_accent_rgb(value: Option<u32>) -> String {
    value
        .map(config::format_rgb)
        .unwrap_or_else(|| "默认".to_string())
}

fn format_time_range(value: TimeRange) -> String {
    match value {
        TimeRange::Today => "今天",
        TimeRange::Yesterday => "昨天",
        TimeRange::Day => "24 小时",
        TimeRange::Week => "7 天",
        TimeRange::Month => "30 天",
        TimeRange::All => "全部",
    }
    .to_string()
}

fn format_request_result(value: RequestResult) -> String {
    match value {
        RequestResult::All => "全部",
        RequestResult::Success => "成功",
        RequestResult::Failed => "失败",
        RequestResult::Truncated => "异常截断",
        RequestResult::ClientDisconnected => "客户端断开",
        RequestResult::Cancelled => "已取消",
        RequestResult::Unknown => "未知",
        RequestResult::Retried => "已重试",
    }
    .to_string()
}

fn format_log_range(value: LogRange) -> String {
    match value {
        LogRange::Live => "实时",
        LogRange::Today => "今天",
        LogRange::Week => "7 天",
        LogRange::Month => "30 天",
        LogRange::Day => "24 小时",
        LogRange::All => "全部",
    }
    .to_string()
}

fn format_log_levels(value: LogLevels) -> String {
    let labels: Vec<&str> = value
        .keys()
        .into_iter()
        .map(|level| match level {
            "error" => "错误",
            "warn" => "警告",
            "info" => "信息",
            "debug" => "调试",
            other => other,
        })
        .collect();
    if labels.is_empty() {
        "全部级别".to_string()
    } else {
        labels.join("、")
    }
}

fn format_auto_refresh(value: AutoRefresh) -> String {
    if value == AutoRefresh::Off {
        "关闭".to_string()
    } else {
        format!("{} 秒", value.seconds())
    }
}

fn format_chart(value: Option<bool>) -> String {
    match value {
        None => "默认展开",
        Some(true) => "折叠",
        Some(false) => "展开",
    }
    .to_string()
}

fn notification_values(settings: &Settings) -> Value {
    Value::Object(
        config::NOTICES
            .iter()
            .enumerate()
            .map(|(index, (key, _, _))| {
                (
                    (*key).to_string(),
                    Value::Bool(settings.notifications.0[index]),
                )
            })
            .collect(),
    )
}
