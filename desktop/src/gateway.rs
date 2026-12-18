//! Supervises the desktop app's own gateway process.
//!
//! The app owns one loopback gateway instance (default `127.0.0.1:7999`, test
//! instance `127.0.0.1:7998`) and never touches the existing 8000/8001 pair. The
//! gateway binary is resolved, spawned with the existing CLI, waited on through
//! `/health`, stopped through `POST /admin/shutdown`, and never killed unless the
//! app itself spawned it and the graceful stop timed out.
//!
//! The process and HTTP edges are traits so the state machine is testable without a
//! real gateway. Tokens are never printed: [`ControlToken`] redacts its `Debug`
//! output and the supervision log only records events and paths.
//!
//! Port changes first drain admitted model requests through the desktop-only
//! control route. Explicit maintenance shares this admission mechanism.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const DEFAULT_INSTANCE_PORT: u16 = 7999;
pub const TEST_INSTANCE_PORT: u16 = 7998;
pub const UPSTREAM_BASE_URL: &str = "https://chat.genai.um.edu.mo";
/// The existing production pair and the cloud pair are never touched.
pub const GOVERNED_PORTS: [u16; 4] = [8000, 8001, 8002, 8003];
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(20);
pub const STOP_TIMEOUT: Duration = Duration::from_secs(10);
pub const HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(100);
pub(crate) const DRAIN_POLL_INTERVAL: Duration = Duration::from_millis(250);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(600);
// The gateway expires an unused desktop drain lease after eight seconds.
const DRAIN_LEASE_TTL: Duration = Duration::from_secs(8);

pub const GATEWAY_BIN_ENV: &str = "UM_DESKTOP_GATEWAY_BIN";
pub const LOGIN_HISTORY_ENV: &str = "CHAT2API_LOGIN_HISTORY_FILE";

static STATUS_REVISIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

fn status_revisions() -> &'static Mutex<HashMap<String, u64>> {
    STATUS_REVISIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn status_revision(base_url: &str) -> u64 {
    status_revisions()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(base_url)
        .copied()
        .unwrap_or(1)
}

pub fn bump_status_revision(base_url: &str) -> u64 {
    let mut revisions = status_revisions()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let revision = revisions.entry(base_url.to_string()).or_insert(1);
    *revision = revision.saturating_add(1);
    *revision
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirectorySetupLocation {
    Instance,
    Profile,
    SupervisionLog,
}

#[derive(Debug)]
struct DirectorySetupError {
    location: DirectorySetupLocation,
    detail: String,
}

impl fmt::Display for DirectorySetupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

/// Every writable runtime file of one app instance.
///
/// Credentials and the desktop settings stay at the app-data root (#120/#123);
/// the token, browser profile, auth evidence, login history and both logs live in
/// `instance/` so the app instance can be started and stopped without touching the
/// existing 8000/8001 data. The app's own supervision events go to `logs/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstancePaths {
    pub app_data: PathBuf,
    pub instance_dir: PathBuf,
    pub control_token: PathBuf,
    pub token: PathBuf,
    pub profile_dir: PathBuf,
    pub auth_state: PathBuf,
    pub login_history: PathBuf,
    pub usage_log: PathBuf,
    pub service_log: PathBuf,
    pub capture_dir: PathBuf,
    pub upstream_faults: PathBuf,
    pub stderr_log: PathBuf,
    pub supervision_log: PathBuf,
}

impl InstancePaths {
    pub fn under(app_data: &Path) -> Self {
        let instance_dir = app_data.join("instance");
        let logs_dir = app_data.join("logs");
        Self {
            app_data: app_data.to_path_buf(),
            control_token: instance_dir.join("admin-control-token"),
            token: instance_dir.join("token.json"),
            profile_dir: instance_dir.join("profile"),
            auth_state: instance_dir.join("auth-state.json"),
            login_history: instance_dir.join("login-history.jsonl"),
            usage_log: instance_dir.join("usage.jsonl"),
            service_log: instance_dir.join("gateway.log"),
            capture_dir: instance_dir.join("capture"),
            upstream_faults: instance_dir.join("upstream-faults.json"),
            stderr_log: instance_dir.join("gateway-stderr.log"),
            supervision_log: logs_dir.join("desktop.log"),
            instance_dir,
        }
    }

    pub fn ensure_dirs(&self) -> Result<(), String> {
        self.ensure_dirs_detailed()
            .map_err(|error| error.to_string())
    }

    fn ensure_dirs_detailed(&self) -> Result<(), DirectorySetupError> {
        for (directory, location) in [
            (&self.instance_dir, DirectorySetupLocation::Instance),
            (&self.profile_dir, DirectorySetupLocation::Profile),
        ] {
            let label = match location {
                DirectorySetupLocation::Instance => "创建实例目录失败",
                DirectorySetupLocation::Profile => "创建资料目录失败",
                DirectorySetupLocation::SupervisionLog => "创建监督日志目录失败",
            };
            std::fs::create_dir_all(directory).map_err(|error| DirectorySetupError {
                location,
                detail: format!("{label}（{}）：{error}", directory.display()),
            })?;
        }
        if let Some(parent) = self.supervision_log.parent() {
            std::fs::create_dir_all(parent).map_err(|error| DirectorySetupError {
                location: DirectorySetupLocation::SupervisionLog,
                detail: format!("创建监督日志目录失败（{}）：{error}", parent.display()),
            })?;
        }
        Ok(())
    }

    pub fn base_url(&self, port: u16) -> String {
        format!("http://127.0.0.1:{port}")
    }
}

/// A 32-byte hex control token.
///
/// `Debug` never prints the value; only [`ControlToken::expose`] returns it for the
/// `X-Admin-Control` header.
#[derive(Clone, PartialEq, Eq)]
pub struct ControlToken(String);

impl ControlToken {
    pub fn generate() -> Result<Self, String> {
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes).map_err(|error| format!("生成控制令牌失败：{error}"))?;
        Ok(Self(hex(&bytes)))
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("控制令牌为空".to_string());
        }
        if trimmed.len() != 64 || !trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("控制令牌格式无效：需要 64 位十六进制".to_string());
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ControlToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ControlToken(<redacted>)")
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Reads the control token or creates it with a current-user-only ACL.
///
/// A missing file is the legal first start and is created atomically: the temp file
/// is hardened before the rename, so the final path never exists with the inherited
/// profile ACL. An empty or malformed existing file is reported, never replaced
/// silently, because it would invalidate the running instance's token.
pub fn ensure_control_token(path: &Path) -> Result<ControlToken, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => ControlToken::parse(&raw)
            .map_err(|error| format!("控制令牌不可用（{}）：{error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let token = ControlToken::generate()?;
            write_control_token(path, &token)
        }
        Err(error) => Err(format!("读取控制令牌失败（{}）：{error}", path.display())),
    }
}

/// Reads the existing control token without creating one.
///
/// The status read runs before the supervisor's first start may have created the
/// token; a missing or malformed file keeps its own reason instead of being
/// replaced, because a replacement would invalidate the running instance.
pub fn load_control_token(path: &Path) -> Result<ControlToken, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => ControlToken::parse(&raw)
            .map_err(|error| format!("控制令牌不可用（{}）：{error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("控制令牌不存在（{}）", path.display()))
        }
        Err(error) => Err(format!("读取控制令牌失败（{}）：{error}", path.display())),
    }
}

fn write_control_token(path: &Path, token: &ControlToken) -> Result<ControlToken, String> {
    let parent = path
        .parent()
        .ok_or_else(|| "控制令牌路径没有父目录".to_string())?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("创建实例目录失败（{}）：{error}", parent.display()))?;
    let temp = parent.join(format!(".admin-control-token.{}.tmp", std::process::id()));
    std::fs::write(&temp, format!("{}\n", token.expose()))
        .map_err(|error| format!("写入控制令牌失败：{error}"))?;
    if let Err(error) = crate::config::harden_private_file(&temp) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        // A concurrent first start may have won the rename. Reuse its token
        // instead of failing with a token the gateway never read.
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(existing) = ControlToken::parse(&raw) {
                return Ok(existing);
            }
        }
        return Err(format!("替换控制令牌失败：{error}"));
    }
    Ok(token.clone())
}

/// The resolved gateway executable plus any interpreter prefix used by tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayProgram {
    pub program: PathBuf,
    pub prefix_args: Vec<OsString>,
}

impl GatewayProgram {
    pub fn plain(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            prefix_args: Vec::new(),
        }
    }

    pub fn with_prefix(program: impl Into<PathBuf>, prefix_args: Vec<OsString>) -> Self {
        Self {
            program: program.into(),
            prefix_args,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinaryError {
    Missing { source: String, path: PathBuf },
    NotExecutable { path: PathBuf, reason: String },
    NotFound { tried: Vec<PathBuf> },
}

impl fmt::Display for BinaryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { source, path } => {
                write!(formatter, "未找到网关二进制：{source}={}", path.display())
            }
            Self::NotExecutable { path, reason } => {
                write!(
                    formatter,
                    "网关二进制不可执行：{}（{reason}）",
                    path.display()
                )
            }
            Self::NotFound { tried } => {
                let paths = tried
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join("；");
                write!(formatter, "未找到网关二进制；已尝试：{paths}")
            }
        }
    }
}

impl std::error::Error for BinaryError {}

/// Resolves `UM_DESKTOP_GATEWAY_BIN`, then `um-gateway.exe` beside the app, then
/// the development `rust/target/release/um-gateway-candidate.exe` in an ancestor.
pub fn resolve_gateway_binary(
    env_override: Option<PathBuf>,
    app_dir: &Path,
) -> Result<GatewayProgram, BinaryError> {
    if let Some(path) = env_override {
        return match executable(&path) {
            Ok(()) => Ok(GatewayProgram::plain(path)),
            Err(ExecutableProblem::Missing) => Err(BinaryError::Missing {
                source: GATEWAY_BIN_ENV.to_string(),
                path,
            }),
            Err(ExecutableProblem::NotExecutable(reason)) => {
                Err(BinaryError::NotExecutable { path, reason })
            }
        };
    }

    let app_binary = app_dir.join("um-gateway.exe");
    let mut tried = vec![app_binary.clone()];
    match executable(&app_binary) {
        Ok(()) => return Ok(GatewayProgram::plain(app_binary)),
        Err(ExecutableProblem::NotExecutable(reason)) => {
            return Err(BinaryError::NotExecutable {
                path: app_binary,
                reason,
            })
        }
        Err(ExecutableProblem::Missing) => {}
    }

    for ancestor in app_dir.ancestors() {
        let dev_binary = ancestor
            .join("rust")
            .join("target")
            .join("release")
            .join("um-gateway-candidate.exe");
        if tried.contains(&dev_binary) {
            continue;
        }
        tried.push(dev_binary.clone());
        match executable(&dev_binary) {
            Ok(()) => return Ok(GatewayProgram::plain(dev_binary)),
            Err(ExecutableProblem::NotExecutable(reason)) => {
                return Err(BinaryError::NotExecutable {
                    path: dev_binary,
                    reason,
                })
            }
            Err(ExecutableProblem::Missing) => {}
        }
    }

    Err(BinaryError::NotFound { tried })
}

enum ExecutableProblem {
    Missing,
    NotExecutable(String),
}

fn executable(path: &Path) -> Result<(), ExecutableProblem> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ExecutableProblem::Missing
        } else {
            ExecutableProblem::NotExecutable(error.to_string())
        }
    })?;
    if !metadata.is_file() {
        return Err(ExecutableProblem::NotExecutable("不是普通文件".to_string()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(ExecutableProblem::NotExecutable(
                "缺少可执行权限".to_string(),
            ));
        }
    }
    Ok(())
}

/// The existing gateway CLI. The gateway has no `--login-history-file` flag, so the
/// login history path travels through `CHAT2API_LOGIN_HISTORY_FILE`.
pub fn gateway_args(port: u16, paths: &InstancePaths) -> Vec<OsString> {
    gateway_args_with_capture_retention(port, paths, 24)
}

pub fn gateway_args_with_capture_retention(
    port: u16,
    paths: &InstancePaths,
    capture_retention_hours: u32,
) -> Vec<OsString> {
    let mut args = Vec::new();
    for value in [
        "--mode",
        "production",
        "--desktop-instance",
        "--port",
        &port.to_string(),
        "--role",
        "local",
        "--upstream-base-url",
        UPSTREAM_BASE_URL,
        "--control-token-file",
    ] {
        args.push(OsString::from(value));
    }
    args.push(paths.control_token.clone().into_os_string());
    for (flag, path) in [
        ("--usage-log", &paths.usage_log),
        ("--service-log", &paths.service_log),
        ("--token-file", &paths.token),
        ("--profile-dir", &paths.profile_dir),
        ("--auth-state-file", &paths.auth_state),
    ] {
        args.push(OsString::from(flag));
        args.push(path.clone().into_os_string());
    }
    args.push(OsString::from("--capture-dir"));
    args.push(paths.capture_dir.clone().into_os_string());
    args.push(OsString::from("--capture-retention-hours"));
    args.push(OsString::from(capture_retention_hours.to_string()));
    args
}

pub fn gateway_env(
    paths: &InstancePaths,
    credentials: Option<&crate::account::Credentials>,
) -> Vec<(OsString, OsString)> {
    let mut envs = vec![
        (
            OsString::from(LOGIN_HISTORY_ENV),
            paths.login_history.clone().into_os_string(),
        ),
        (
            OsString::from("CHAT2API_UPSTREAM_FAULT_LOG"),
            paths.upstream_faults.clone().into_os_string(),
        ),
    ];
    if let Some(credentials) = credentials {
        envs.push((
            OsString::from(crate::account::ACCOUNT_ENV),
            OsString::from(&credentials.account),
        ));
        envs.push((
            OsString::from(crate::account::PASSWORD_ENV),
            OsString::from(&credentials.password),
        ));
    }
    envs
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrainAction {
    Wait,
    Commit,
    Cancel,
}

/// The HTTP edge of the gateway's health and authenticated lifecycle routes.
pub trait GatewayHttp: Send + Sync {
    fn health(&self, base_url: &str) -> Result<(), String>;
    /// In addition to health, prove possession of this instance's control token.
    fn instance_health(&self, base_url: &str, token: &ControlToken) -> Result<(), String>;
    fn shutdown(&self, base_url: &str, token: &ControlToken) -> Result<(), String>;
    fn port_switch_drain(
        &self,
        base_url: &str,
        token: &ControlToken,
        lease: &str,
        action: DrainAction,
    ) -> Result<usize, String>;
    fn listener_down(&self, base_url: &str) -> bool;
}

pub struct HttpGateway {
    agent: ureq::Agent,
}

impl HttpGateway {
    pub fn new() -> Self {
        Self::with_timeout(Duration::from_secs(2))
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            agent: crate::local_http::agent(timeout),
        }
    }
}

impl Default for HttpGateway {
    fn default() -> Self {
        Self::new()
    }
}

fn check_health_body(response: ureq::Response) -> Result<(), String> {
    let body: serde_json::Value = crate::local_http::read_json(response)
        .map_err(|error| error.message("健康响应不是有效 JSON"))?;
    if body.get("chat2api_version").is_none() {
        return Err("不是本机网关".to_string());
    }
    if body.get("status").and_then(serde_json::Value::as_str) == Some("ok") {
        Ok(())
    } else {
        Err("本机网关状态异常".to_string())
    }
}

impl GatewayHttp for HttpGateway {
    fn health(&self, base_url: &str) -> Result<(), String> {
        let url = format!("{}/health", base_url.trim_end_matches('/'));
        let response = self
            .agent
            .get(&url)
            .call()
            .map_err(|error| crate::local_http::request_error(&url, error))?;
        check_health_body(response)
    }

    fn instance_health(&self, base_url: &str, token: &ControlToken) -> Result<(), String> {
        let url = format!("{}/health", base_url.trim_end_matches('/'));
        let response = crate::local_http::verified_health(&self.agent, base_url, token.expose())
            .map_err(|error| crate::local_http::request_error(&url, error))?;
        check_health_body(response)
    }

    fn shutdown(&self, base_url: &str, token: &ControlToken) -> Result<(), String> {
        let url = format!("{}/admin/shutdown", base_url.trim_end_matches('/'));
        self.agent
            .post(&url)
            .set("X-Admin-Control", token.expose())
            .call()
            .map(|_| ())
            .map_err(|error| crate::local_http::request_error(&url, error))
    }

    fn port_switch_drain(
        &self,
        base_url: &str,
        token: &ControlToken,
        lease: &str,
        action: DrainAction,
    ) -> Result<usize, String> {
        let url = format!(
            "{}/admin/desktop/port-switch",
            base_url.trim_end_matches('/')
        );
        let (verb, expected_status) = match action {
            DrainAction::Wait => ("wait", 200),
            DrainAction::Commit => ("commit", 202),
            DrainAction::Cancel => ("cancel", 200),
        };
        let response = self
            .agent
            .post(&url)
            .set("X-Admin-Control", token.expose())
            .set("X-Desktop-Port-Switch", lease)
            .set("X-Desktop-Port-Switch-Action", verb)
            .call()
            .map_err(|error| crate::local_http::request_error(&url, error))?;
        if response.status() != expected_status {
            return Err(format!("意外的 HTTP {}", response.status()));
        }
        let body: serde_json::Value = crate::local_http::read_json(response)
            .map_err(|error| error.message("端口切换响应不是有效 JSON"))?;
        match action {
            DrainAction::Wait => body
                .get("in_flight")
                .and_then(serde_json::Value::as_u64)
                .and_then(|count| usize::try_from(count).ok())
                .ok_or_else(|| "网关未返回有效的在途请求数".to_string()),
            DrainAction::Commit if body["status"] == "stopping" => Ok(0),
            DrainAction::Cancel if body["status"] == "accepting" => Ok(0),
            _ => Err("网关未返回预期的服务状态".to_string()),
        }
    }

    fn listener_down(&self, base_url: &str) -> bool {
        let Some(port) = base_url
            .strip_prefix("http://")
            .and_then(|addr| addr.parse::<std::net::SocketAddr>().ok())
            .map(|addr| addr.port())
        else {
            return false;
        };
        // A successful loopback bind proves the old listener is gone. A
        // connect probe can time out on a firewall-dropped SYN even after the
        // process closed the port, which made the desktop switch wait ten
        // seconds and then report a stop failure.
        port_available(port).is_ok()
    }
}

pub trait Sleeper: Send + Sync {
    fn sleep(&self, duration: Duration);
}

pub struct ThreadSleeper;

impl Sleeper for ThreadSleeper {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// One observed process exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessExit {
    pub code: Option<i32>,
}

impl ProcessExit {
    pub fn describe(&self) -> String {
        match self.code {
            Some(code) => format!("退出码 {code}"),
            None => "退出码未知".to_string(),
        }
    }
}

pub trait ChildProcess: Send {
    fn id(&self) -> u32;
    fn try_wait(&mut self) -> Result<Option<ProcessExit>, String>;
    fn kill(&mut self) -> Result<(), String>;
}

/// The process edge; tests inject a fake so no real gateway is needed.
pub trait ProcessLauncher: Send {
    fn spawn(
        &self,
        program: &GatewayProgram,
        args: &[OsString],
        envs: &[(OsString, OsString)],
        stderr_log: &Path,
    ) -> Result<Box<dyn ChildProcess>, String>;
}

pub struct SystemLauncher;

impl ProcessLauncher for SystemLauncher {
    fn spawn(
        &self,
        program: &GatewayProgram,
        args: &[OsString],
        envs: &[(OsString, OsString)],
        stderr_log: &Path,
    ) -> Result<Box<dyn ChildProcess>, String> {
        use std::process::{Command, Stdio};

        if let Some(parent) = stderr_log.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建网关 stderr 目录失败：{error}"))?;
        }
        // 清理错误日志关闭读取句柄并原子替换时，不得在中途重建它。
        let _stderr_guard = um_gateway::retention_lock::RetentionLock::acquire(stderr_log)?;
        let stderr = std::fs::File::create(stderr_log).map_err(|error| {
            format!(
                "创建网关 stderr 日志失败（{}）：{error}",
                stderr_log.display()
            )
        })?;
        let mut command = Command::new(&program.program);
        command.args(&program.prefix_args).args(args);
        command
            .env_remove(crate::account::ACCOUNT_ENV)
            .env_remove(crate::account::PASSWORD_ENV)
            .env_remove("CHAT2API_UPSTREAM_TOKEN");
        for (key, value) in envs {
            command.env(key, value);
        }
        if let Some(instance_dir) = stderr_log.parent() {
            command.current_dir(instance_dir);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let child = command.spawn().map_err(|error| {
            format!(
                "启动本机网关进程失败（{}）：{error}",
                program.program.display()
            )
        })?;
        Ok(Box::new(SystemChild { child }))
    }
}

struct SystemChild {
    child: std::process::Child,
}

impl ChildProcess for SystemChild {
    fn id(&self) -> u32 {
        self.child.id()
    }

    fn try_wait(&mut self) -> Result<Option<ProcessExit>, String> {
        self.child
            .try_wait()
            .map(|exit| {
                exit.map(|status| ProcessExit {
                    code: status.code(),
                })
            })
            .map_err(|error| error.to_string())
    }

    fn kill(&mut self) -> Result<(), String> {
        self.child.kill().map_err(|error| error.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership {
    Managed,
    Attached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    UserRequested,
    PortSwitch,
    CredentialsChanged,
    Shutdown,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserRequested => "user",
            Self::PortSwitch => "port_switch",
            Self::CredentialsChanged => "credentials",
            Self::Shutdown => "shutdown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewaySetupFailure {
    InstanceDirectoryUnavailable,
    ProfileDirectoryUnavailable,
    ProfilePathOccupied,
    SupervisionLogDirectoryUnavailable,
    ControlPathOccupied,
    ControlTokenUnavailable,
    MissingBinary,
    BinaryNotExecutable,
    ReservedPort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayStartFailure {
    SpawnFailed,
    Exited { code: Option<i32> },
    WaitFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayState {
    Starting,
    Stopped,
    Running {
        ownership: Ownership,
    },
    PortInUse {
        port: u16,
        reason: String,
    },
    StartFailed {
        reason: String,
        kind: GatewayStartFailure,
    },
    HealthTimeout {
        reason: String,
    },
    StopFailed {
        reason: String,
    },
    SetupFailed {
        reason: String,
        kind: GatewaySetupFailure,
    },
}

impl GatewayState {
    pub fn value(&self) -> &'static str {
        match self {
            Self::Starting => "正在启动",
            Self::Stopped => "已停止",
            Self::Running { .. } => "运行中",
            Self::PortInUse { .. } => "端口被占用",
            Self::StartFailed { .. } => "启动失败",
            Self::HealthTimeout { .. } => "启动未就绪",
            Self::StopFailed { .. } => "停止失败",
            Self::SetupFailed {
                kind: GatewaySetupFailure::InstanceDirectoryUnavailable,
                ..
            } => "实例目录不可用",
            Self::SetupFailed {
                kind: GatewaySetupFailure::ProfileDirectoryUnavailable,
                ..
            } => "资料目录不可用",
            Self::SetupFailed {
                kind: GatewaySetupFailure::ProfilePathOccupied,
                ..
            } => "资料目录不可用",
            Self::SetupFailed {
                kind: GatewaySetupFailure::SupervisionLogDirectoryUnavailable,
                ..
            } => "日志目录不可用",
            Self::SetupFailed {
                kind: GatewaySetupFailure::ControlPathOccupied,
                ..
            } => "控制文件路径不可用",
            Self::SetupFailed {
                kind: GatewaySetupFailure::ControlTokenUnavailable,
                ..
            } => "控制凭据不可用",
            Self::SetupFailed {
                kind: GatewaySetupFailure::MissingBinary,
                ..
            } => "缺少网关程序",
            Self::SetupFailed {
                kind: GatewaySetupFailure::BinaryNotExecutable,
                ..
            } => "网关程序不可用",
            Self::SetupFailed {
                kind: GatewaySetupFailure::ReservedPort,
                ..
            } => "端口不可用",
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Self::Starting => "正在等待本机网关的 /health".to_string(),
            Self::Stopped => "本机网关未运行".to_string(),
            Self::Running {
                ownership: Ownership::Managed,
            } => "App 拉起并监督".to_string(),
            Self::Running {
                ownership: Ownership::Attached,
            } => "接入已有实例，未重复启动".to_string(),
            Self::PortInUse { reason, .. }
            | Self::StartFailed { reason, .. }
            | Self::HealthTimeout { reason }
            | Self::StopFailed { reason }
            | Self::SetupFailed { reason, .. } => reason.clone(),
        }
    }

    fn guidance(&self) -> String {
        match self {
            Self::Starting => {
                "正在等待本机网关健康检查。等待启动完成，持续未就绪时查看运行日志。".to_string()
            }
            Self::Stopped => "本机网关未运行。需要时在维护操作中启动网关。".to_string(),
            Self::Running { .. } => self.detail(),
            Self::PortInUse { port, .. } => format!(
                "127.0.0.1:{port} 已被其他程序监听。请在设置中更换端口，或确认占用程序后自行关闭。"
            ),
            Self::StartFailed { kind, .. } => match kind {
                GatewayStartFailure::SpawnFailed => {
                    "本机网关进程未能创建。请检查程序权限后重启网关。".to_string()
                }
                GatewayStartFailure::Exited { code: Some(code) } => {
                    format!("本机网关进程启动后退出，退出码 {code}。请查看运行日志后重启网关。")
                }
                GatewayStartFailure::Exited { code: None } => {
                    "本机网关进程启动后退出。请查看运行日志后重启网关。".to_string()
                }
                GatewayStartFailure::WaitFailed => {
                    "等待本机网关进程失败。请查看运行日志后重启网关。".to_string()
                }
            },
            Self::HealthTimeout { .. } => {
                "健康检查在限定时间内未通过。稍后刷新，持续失败时查看运行日志。".to_string()
            }
            Self::StopFailed { .. } => "本机网关未确认停止。查看运行日志并重试停止。".to_string(),
            Self::SetupFailed { kind, .. } => match kind {
                GatewaySetupFailure::InstanceDirectoryUnavailable => {
                    "实例目录无法创建。请检查数据目录权限后重启网关。".to_string()
                }
                GatewaySetupFailure::ProfileDirectoryUnavailable => {
                    "资料目录无法创建。请检查数据目录权限或现有资料目录后重启网关。".to_string()
                }
                GatewaySetupFailure::ProfilePathOccupied => {
                    "网关资料目录被同名文件占用。请将该文件改名后重启网关。".to_string()
                }
                GatewaySetupFailure::SupervisionLogDirectoryUnavailable => {
                    "日志目录无法创建。请检查数据目录权限后重启网关。".to_string()
                }
                GatewaySetupFailure::ControlPathOccupied => {
                    "控制文件路径被同名目录占用。请将该目录改名后重启网关。".to_string()
                }
                GatewaySetupFailure::ControlTokenUnavailable => {
                    "控制凭据不可用。请检查实例目录权限并保留现有控制文件后重启网关。".to_string()
                }
                GatewaySetupFailure::MissingBinary => {
                    "未找到网关程序。请检查安装目录或重新安装后重启网关。".to_string()
                }
                GatewaySetupFailure::BinaryNotExecutable => {
                    "网关程序存在但无法执行。请检查文件权限或重新安装后重启网关。".to_string()
                }
                GatewaySetupFailure::ReservedPort => {
                    "当前端口不可用于本机网关。请在设置中更换端口。".to_string()
                }
            },
        }
    }

    pub fn tone(&self) -> crate::overview::Tone {
        match self {
            Self::Running { .. } => crate::overview::Tone::Good,
            Self::Starting | Self::Stopped => crate::overview::Tone::Warn,
            Self::PortInUse { .. }
            | Self::StartFailed { .. }
            | Self::HealthTimeout { .. }
            | Self::StopFailed { .. }
            | Self::SetupFailed { .. } => crate::overview::Tone::Bad,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayStatus {
    pub state: GatewayState,
    pub port: u16,
    pub base_url: String,
    pub supervision_log: PathBuf,
}

impl GatewayStatus {
    pub fn confirms_running_at(&self, base_url: &str) -> bool {
        self.port != 0
            && matches!(self.state, GatewayState::Running { .. })
            && self.base_url == base_url
            && self.base_url == format!("http://127.0.0.1:{}", self.port)
    }

    pub fn card(&self) -> crate::overview::Card {
        crate::overview::Card {
            label: "网关监督",
            value: self.state.value().to_string(),
            detail: self.state.guidance(),
            tone: self.state.tone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortSwitch {
    Unchanged {
        port: u16,
    },
    Switched {
        from: u16,
        to: u16,
    },
    Rejected {
        from: u16,
        to: u16,
        reason: String,
    },
    Restored {
        from: u16,
        to: u16,
        reason: String,
    },
    RestoreFailed {
        from: u16,
        to: u16,
        reason: String,
        restore_error: String,
    },
    Unconfirmed {
        from: u16,
        to: u16,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortSwitchProgress {
    Waiting { in_flight: usize },
    Switching,
    Restoring,
}

enum HealthWait {
    Healthy,
    Exited(ProcessExit),
    Timeout,
    WaitFailed(String),
}

enum ExitWait {
    Exited(ProcessExit),
    TimedOut,
    Failed(String),
}

enum DrainFailure {
    BeforeStop(String),
    Unconfirmed(String),
}

enum ManagedChildCheck {
    Alive,
    Stopped,
    Unknown(String),
}

enum DrainOwner {
    Confirmed,
    Stopped,
    Unconfirmed { child_unknown: bool, error: String },
}

fn unconfirmed_drain_reason(detail: &str, error: &str) -> String {
    format!(
        "排空状态未确认：{detail}；租约最长约 {} 秒，期间新请求可能被拒绝（{error}）",
        DRAIN_LEASE_TTL.as_secs()
    )
}

const KILL_TIMEOUT: Duration = Duration::from_secs(2);

/// Owns the single app-instance gateway child.
pub struct GatewaySupervisor {
    limits: um_gateway::config::DesktopLimits,
    capture_retention_hours: u32,
    port: u16,
    paths: InstancePaths,
    program: Result<GatewayProgram, BinaryError>,
    http: std::sync::Arc<dyn GatewayHttp>,
    launcher: Box<dyn ProcessLauncher>,
    sleeper: Box<dyn Sleeper>,
    token: Option<ControlToken>,
    credentials: Option<crate::account::Credentials>,
    child: Option<Box<dyn ChildProcess>>,
    state: GatewayState,
    resolve_program: Option<Box<dyn Fn() -> Result<GatewayProgram, BinaryError> + Send>>,
}

impl GatewaySupervisor {
    pub fn new(
        port: u16,
        paths: InstancePaths,
        program: Result<GatewayProgram, BinaryError>,
        http: std::sync::Arc<dyn GatewayHttp>,
        launcher: Box<dyn ProcessLauncher>,
        sleeper: Box<dyn Sleeper>,
    ) -> Self {
        Self {
            port,
            paths,
            program,
            http,
            launcher,
            sleeper,
            limits: Default::default(),
            capture_retention_hours: 24,
            token: None,
            credentials: None,
            child: None,
            state: GatewayState::Stopped,
            resolve_program: None,
        }
    }

    pub fn set_program_resolver(
        &mut self,
        resolver: impl Fn() -> Result<GatewayProgram, BinaryError> + Send + 'static,
    ) {
        self.resolve_program = Some(Box::new(resolver));
    }

    pub fn set_limits(&mut self, limits: um_gateway::config::DesktopLimits) {
        self.limits = limits;
    }

    /// #197 supplies `DesktopConfig.retention.content_capture_hours`.
    pub fn set_capture_retention_hours(&mut self, hours: u32) {
        self.capture_retention_hours = hours;
    }

    fn instance_health(&self) -> Result<(), String> {
        let token = self
            .token
            .as_ref()
            .ok_or_else(|| "控制令牌不可用".to_string())?;
        self.http.instance_health(&self.base_url(), token)
    }

    // An attached process has no child handle. Losing proof must not turn a
    // possibly live listener into a free slot, or authorize a replacement.
    fn has_attachment(&self) -> bool {
        self.child.is_none()
            && self.token.is_some()
            && matches!(
                self.state,
                GatewayState::Running {
                    ownership: Ownership::Attached
                } | GatewayState::HealthTimeout { .. }
            )
    }

    fn unconfirmed_attachment(&mut self) {
        self.state = GatewayState::HealthTimeout {
            reason: "无法确认已连接的本机网关归属".to_string(),
        };
    }

    /// Only a confirmed exit of our managed child permits one recovery attempt.
    pub fn monitor_exit(&mut self, enabled: bool) -> Option<GatewayStatus> {
        if self.has_attachment() {
            let confirmed = self.instance_health().is_ok();
            if confirmed == matches!(self.state, GatewayState::Running { .. }) {
                return None;
            }
            if confirmed {
                self.state = GatewayState::Running {
                    ownership: Ownership::Attached,
                };
            } else {
                self.unconfirmed_attachment();
            }
            bump_status_revision(&self.base_url());
            return Some(self.status());
        }
        if !matches!(
            self.state,
            GatewayState::Running {
                ownership: Ownership::Managed
            }
        ) {
            return None;
        }
        let exit = match self.child.as_mut()?.try_wait() {
            Ok(Some(exit)) => exit,
            Ok(None) => return None,
            Err(e) => {
                self.append_log("wait_failed", serde_json::json!({"reason":e}));
                return None;
            }
        };
        self.child = None;
        self.append_log(
            "unexpected_exit",
            serde_json::json!({"exit":exit.describe(),"auto_recovery":enabled}),
        );
        self.state = GatewayState::Stopped;
        bump_status_revision(&self.base_url());
        if !enabled {
            return Some(self.status());
        }
        Some(self.start_or_attach())
    }

    /// The credentials handed to the next spawned child.
    ///
    /// Changing them does not touch a running child; call [`Self::restart`] to
    /// apply them to this instance.
    pub fn set_credentials(&mut self, credentials: Option<crate::account::Credentials>) {
        self.credentials = credentials;
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn paths(&self) -> &InstancePaths {
        &self.paths
    }

    pub fn child_count(&self) -> usize {
        usize::from(self.child.is_some())
    }

    pub fn status(&self) -> GatewayStatus {
        GatewayStatus {
            state: self.state.clone(),
            port: self.port,
            base_url: self.base_url(),
            supervision_log: self.paths.supervision_log.clone(),
        }
    }

    fn base_url(&self) -> String {
        self.paths.base_url(self.port)
    }

    /// Attaches to a healthy instance or starts exactly one managed child.
    pub fn start_or_attach(&mut self) -> GatewayStatus {
        bump_status_revision(&self.base_url());
        if let Some(program) = self.resolve_program.as_ref().map(|resolve| resolve()) {
            self.program = program;
        }
        if desktop_port_reserved(self.port) {
            self.state = GatewayState::SetupFailed {
                reason: format!("127.0.0.1:{} 为保留端口", self.port),
                kind: GatewaySetupFailure::ReservedPort,
            };
            return self.status();
        }
        if std::fs::metadata(&self.paths.profile_dir).is_ok_and(|metadata| metadata.is_file()) {
            let reason = "网关资料目录被同名文件占用".to_string();
            self.state = GatewayState::SetupFailed {
                reason: reason.clone(),
                kind: GatewaySetupFailure::ProfilePathOccupied,
            };
            self.append_log(
                "setup_failed",
                serde_json::json!({ "kind": "ProfilePathOccupied" }),
            );
            return self.status();
        }
        if let Err(error) = self.paths.ensure_dirs_detailed() {
            let kind = match error.location {
                DirectorySetupLocation::Instance => {
                    GatewaySetupFailure::InstanceDirectoryUnavailable
                }
                DirectorySetupLocation::Profile => GatewaySetupFailure::ProfileDirectoryUnavailable,
                DirectorySetupLocation::SupervisionLog => {
                    GatewaySetupFailure::SupervisionLogDirectoryUnavailable
                }
            };
            let reason = error.to_string();
            self.state = GatewayState::SetupFailed { reason, kind };
            self.append_log(
                "setup_failed",
                serde_json::json!({ "kind": format!("{kind:?}") }),
            );
            return self.status();
        }
        if self.child.is_some() {
            let exited = match self.child.as_mut() {
                Some(child) => matches!(child.try_wait(), Ok(Some(_))),
                None => false,
            };
            if !exited {
                return self.probe_managed();
            }
            self.child = None;
        }
        // Never create a token to claim an already occupied port.
        self.token = load_control_token(&self.paths.control_token).ok();
        if self.instance_health().is_ok() {
            self.state = GatewayState::Running {
                ownership: Ownership::Attached,
            };
            self.append_log("attach", serde_json::json!({ "port": self.port }));
            return self.status();
        }
        if let Err(reason) = port_available(self.port) {
            self.state = GatewayState::PortInUse {
                port: self.port,
                reason: reason.clone(),
            };
            self.append_log(
                "port_in_use",
                serde_json::json!({ "port": self.port, "reason": reason }),
            );
            return self.status();
        }
        let program = match &self.program {
            Ok(program) => program.clone(),
            Err(error) => {
                let reason = error.to_string();
                let kind = match error {
                    BinaryError::NotExecutable { .. } => GatewaySetupFailure::BinaryNotExecutable,
                    BinaryError::Missing { .. } | BinaryError::NotFound { .. } => {
                        GatewaySetupFailure::MissingBinary
                    }
                };
                self.state = GatewayState::SetupFailed {
                    reason: reason.clone(),
                    kind,
                };
                self.append_log(
                    "setup_failed",
                    serde_json::json!({ "kind": format!("{kind:?}") }),
                );
                return self.status();
            }
        };
        if std::fs::metadata(&self.paths.control_token).is_ok_and(|metadata| metadata.is_dir()) {
            let reason = "控制文件路径被同名目录占用".to_string();
            self.state = GatewayState::SetupFailed {
                reason: reason.clone(),
                kind: GatewaySetupFailure::ControlPathOccupied,
            };
            self.append_log(
                "setup_failed",
                serde_json::json!({ "kind": "ControlPathOccupied" }),
            );
            return self.status();
        }
        let token = match ensure_control_token(&self.paths.control_token) {
            Ok(token) => token,
            Err(error) => {
                self.state = GatewayState::SetupFailed {
                    reason: error.clone(),
                    kind: GatewaySetupFailure::ControlTokenUnavailable,
                };
                self.append_log(
                    "setup_failed",
                    serde_json::json!({ "kind": "ControlTokenUnavailable" }),
                );
                return self.status();
            }
        };
        self.token = Some(token);
        let mut args = gateway_args_with_capture_retention(
            self.port,
            &self.paths,
            self.capture_retention_hours,
        );
        args.push("--desktop-limits".into());
        args.push(
            serde_json::to_string(&self.limits)
                .expect("numeric limits")
                .into(),
        );
        let envs = gateway_env(&self.paths, self.credentials.as_ref());
        let child = match self
            .launcher
            .spawn(&program, &args, &envs, &self.paths.stderr_log)
        {
            Ok(child) => child,
            Err(error) => {
                let reason = format!("启动本机网关进程失败：{error}");
                self.state = GatewayState::StartFailed {
                    reason: reason.clone(),
                    kind: GatewayStartFailure::SpawnFailed,
                };
                self.append_log(
                    "start_failed",
                    serde_json::json!({
                        "port": self.port,
                        "kind": "SpawnFailed"
                    }),
                );
                return self.status();
            }
        };
        self.child = Some(child);
        self.state = GatewayState::Starting;
        self.append_log(
            "start",
            serde_json::json!({
                "port": self.port,
                "binary": program
                    .program
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "um-gateway".to_string())
            }),
        );
        match self.wait_for_health(HEALTH_TIMEOUT) {
            HealthWait::Healthy => {
                self.state = GatewayState::Running {
                    ownership: Ownership::Managed,
                };
                self.append_log("healthy", serde_json::json!({ "port": self.port }));
            }
            HealthWait::Exited(exit) => {
                self.child = None;
                let reason = format!(
                    "网关进程退出（{}）；stderr：{}",
                    exit.describe(),
                    self.stderr_tail()
                );
                self.state = GatewayState::StartFailed {
                    reason: reason.clone(),
                    kind: GatewayStartFailure::Exited { code: exit.code },
                };
                self.append_log(
                    "start_failed",
                    serde_json::json!({
                        "port": self.port,
                        "kind": "Exited",
                        "exit_code": exit.code
                    }),
                );
            }
            HealthWait::Timeout => {
                let reason = format!("20 秒内 127.0.0.1:{}  未通过健康与实例归属校验", self.port);
                self.state = GatewayState::HealthTimeout {
                    reason: reason.clone(),
                };
                self.append_log(
                    "health_timeout",
                    serde_json::json!({ "port": self.port, "reason": reason }),
                );
            }
            HealthWait::WaitFailed(error) => {
                let reason = format!("等待网关进程失败：{error}");
                self.state = GatewayState::StartFailed {
                    reason: reason.clone(),
                    kind: GatewayStartFailure::WaitFailed,
                };
                self.append_log(
                    "start_failed",
                    serde_json::json!({
                        "port": self.port,
                        "kind": "WaitFailed"
                    }),
                );
            }
        }
        self.status()
    }

    fn probe_managed(&mut self) -> GatewayStatus {
        if self.instance_health().is_ok() {
            self.state = GatewayState::Running {
                ownership: Ownership::Managed,
            };
        } else {
            self.state = GatewayState::HealthTimeout {
                reason: format!("127.0.0.1:{}  未通过健康与实例归属校验", self.port),
            };
        }
        self.status()
    }

    fn wait_for_health(&mut self, timeout: Duration) -> HealthWait {
        let mut waited = Duration::ZERO;
        loop {
            if self.instance_health().is_ok() {
                return HealthWait::Healthy;
            }
            if let Some(child) = self.child.as_mut() {
                match child.try_wait() {
                    Ok(Some(exit)) => return HealthWait::Exited(exit),
                    Ok(None) => {}
                    Err(error) => return HealthWait::WaitFailed(error),
                }
            }
            if waited >= timeout {
                return HealthWait::Timeout;
            }
            self.sleeper.sleep(HEALTH_POLL_INTERVAL);
            waited += HEALTH_POLL_INTERVAL;
        }
    }

    /// Stops the instance, waiting for the child before killing it.
    pub fn stop(&mut self, reason: StopReason) -> GatewayStatus {
        bump_status_revision(&self.base_url());
        let managed = self.child.is_some();
        let attached = self.has_attachment();
        if !managed && !attached {
            return self.status();
        }
        if attached && self.http.listener_down(&self.base_url()) {
            self.state = GatewayState::Stopped;
            return self.status();
        }
        let token = self.token.clone();
        let Some(token) = token else {
            let reason = "控制令牌不可用，无法停止网关".to_string();
            self.state = GatewayState::StopFailed {
                reason: reason.clone(),
            };
            self.append_log(
                "stop_failed",
                serde_json::json!({ "port": self.port, "reason": reason }),
            );
            return self.status();
        };
        let shutdown_error = match self.instance_health() {
            Ok(()) => self.http.shutdown(&self.base_url(), &token).err(),
            Err(_) if attached => {
                self.unconfirmed_attachment();
                return self.status();
            }
            // A managed child can still be reaped through its own OS handle.
            Err(error) => Some(error),
        };
        self.wait_until_stopped(reason, shutdown_error, true)
    }

    fn wait_until_stopped(
        &mut self,
        reason: StopReason,
        shutdown_error: Option<String>,
        allow_force: bool,
    ) -> GatewayStatus {
        let managed = self.child.is_some();
        let wait = if managed {
            self.wait_for_exit(STOP_TIMEOUT)
        } else if self.wait_for_health_down(STOP_TIMEOUT, reason == StopReason::PortSwitch) {
            ExitWait::Exited(ProcessExit { code: None })
        } else {
            ExitWait::TimedOut
        };
        match wait {
            ExitWait::Exited(exit) => {
                self.child = None;
                self.state = GatewayState::Stopped;
                self.append_log(
                    "stop",
                    serde_json::json!({
                        "port": self.port,
                        "reason": reason.as_str(),
                        "forced": false,
                        "exit": exit.describe(),
                    }),
                );
            }
            ExitWait::TimedOut if managed && allow_force => match self.force_kill() {
                Ok(()) => {
                    self.child = None;
                    self.state = GatewayState::Stopped;
                    self.append_log(
                        "stop",
                        serde_json::json!({
                            "port": self.port,
                            "reason": reason.as_str(),
                            "forced": true,
                        }),
                    );
                }
                Err(error) => {
                    let reason = format!("停止网关失败：{error}");
                    self.state = GatewayState::StopFailed {
                        reason: reason.clone(),
                    };
                    self.append_log(
                        "stop_failed",
                        serde_json::json!({ "port": self.port, "reason": reason }),
                    );
                }
            },
            ExitWait::TimedOut => {
                let shutdown = shutdown_error
                    .map(|error| format!("；shutdown 请求失败：{error}"))
                    .unwrap_or_default();
                let reason = format!("10 秒内未停止 127.0.0.1:{}{shutdown}", self.port);
                self.state = GatewayState::StopFailed {
                    reason: reason.clone(),
                };
                self.append_log(
                    "stop_failed",
                    serde_json::json!({ "port": self.port, "reason": reason }),
                );
            }
            ExitWait::Failed(error) => {
                let reason = format!("等待网关进程退出失败：{error}");
                self.state = GatewayState::StopFailed {
                    reason: reason.clone(),
                };
                self.append_log(
                    "stop_failed",
                    serde_json::json!({ "port": self.port, "reason": reason }),
                );
            }
        }
        self.status()
    }

    /// Replaces the running instance so the current credentials environment
    /// applies to the new child. A failed stop leaves the old child untouched.
    pub fn restart(&mut self, reason: StopReason) -> GatewayStatus {
        self.restart_with_cancel(reason, &|| false)
    }

    pub fn restart_with_cancel(
        &mut self,
        reason: StopReason,
        cancelled: &dyn Fn() -> bool,
    ) -> GatewayStatus {
        if cancelled() {
            return self.status();
        }
        let has_instance = self.child.is_some()
            || matches!(
                self.state,
                GatewayState::Running { .. }
                    | GatewayState::Starting
                    | GatewayState::HealthTimeout { .. }
            );
        if has_instance {
            let stopped = self.stop(reason);
            if !matches!(stopped.state, GatewayState::Stopped) {
                return stopped;
            }
        }
        if cancelled() {
            return self.status();
        }
        let started = self.start_or_attach();
        self.append_log(
            "restart",
            serde_json::json!({ "port": self.port, "reason": reason.as_str() }),
        );
        started
    }

    fn wait_for_exit(&mut self, timeout: Duration) -> ExitWait {
        let mut waited = Duration::ZERO;
        loop {
            let Some(child) = self.child.as_mut() else {
                return ExitWait::Exited(ProcessExit { code: None });
            };
            match child.try_wait() {
                Ok(Some(exit)) => return ExitWait::Exited(exit),
                Ok(None) => {}
                Err(error) => return ExitWait::Failed(error),
            }
            if waited >= timeout {
                return ExitWait::TimedOut;
            }
            self.sleeper.sleep(HEALTH_POLL_INTERVAL);
            waited += HEALTH_POLL_INTERVAL;
        }
    }

    fn wait_for_health_down(&mut self, timeout: Duration, verify_listener: bool) -> bool {
        let mut waited = Duration::ZERO;
        loop {
            let base = self.base_url();
            let down = if verify_listener {
                self.http.listener_down(&base)
            } else {
                self.http.health(&base).is_err()
            };
            if down {
                return true;
            }
            if waited >= timeout {
                return false;
            }
            self.sleeper.sleep(HEALTH_POLL_INTERVAL);
            waited += HEALTH_POLL_INTERVAL;
        }
    }

    fn force_kill(&mut self) -> Result<(), String> {
        let kill_error = match self.child.as_mut() {
            Some(child) => child.kill().err(),
            None => None,
        };
        match self.wait_for_exit(KILL_TIMEOUT) {
            ExitWait::Exited(_) => Ok(()),
            ExitWait::TimedOut => Err(match kill_error {
                Some(error) => format!("kill 失败：{error}"),
                None => "kill 后进程仍未退出".to_string(),
            }),
            ExitWait::Failed(error) => Err(error),
        }
    }

    pub fn switch_port(
        &mut self,
        new_port: u16,
        save: &mut dyn FnMut(u16) -> Result<(), String>,
    ) -> PortSwitch {
        self.switch_port_with_progress(new_port, save, &mut |_| {}, &|| false)
    }

    /// Stops admission, drains the old listener, then changes the saved port.
    /// The caller can preempt the wait with a separate explicit quit action.
    pub fn switch_port_with_progress(
        &mut self,
        new_port: u16,
        save: &mut dyn FnMut(u16) -> Result<(), String>,
        progress: &mut dyn FnMut(PortSwitchProgress),
        cancelled: &dyn Fn() -> bool,
    ) -> PortSwitch {
        let from = self.port;
        let reject = |reason| PortSwitch::Rejected {
            from,
            to: new_port,
            reason,
        };
        if new_port == from {
            return PortSwitch::Unchanged { port: from };
        }
        if desktop_port_reserved(new_port) {
            return reject(format!("127.0.0.1:{new_port} 为保留端口"));
        }
        if let Err(reason) = port_available(new_port) {
            return reject(reason);
        }
        if cancelled() {
            return reject("已取消端口切换".to_string());
        }
        let has_listener = self.child.is_some()
            || self.has_attachment()
            || matches!(
                self.state,
                GatewayState::Running { .. } | GatewayState::StopFailed { .. }
            );
        if has_listener {
            match self.drain_before_switch(new_port, progress, cancelled) {
                Ok(()) => {}
                Err(DrainFailure::BeforeStop(reason)) => {
                    // A committed drain closes the old listener before the stop
                    // wait finishes. If it is already gone, bring the old port
                    // back before reporting the failure; an explicit quit keeps
                    // the stopped state instead.
                    if !cancelled() && self.http.listener_down(&self.base_url()) {
                        return self.restore_port(from, new_port, reason, Ok(()), progress);
                    }
                    return reject(reason);
                }
                Err(DrainFailure::Unconfirmed(reason)) => {
                    return PortSwitch::Unconfirmed {
                        from,
                        to: new_port,
                        reason,
                    };
                }
            }
        } else {
            progress(PortSwitchProgress::Switching);
        }
        if cancelled() {
            return reject("已取消端口切换".to_string());
        }
        if let Err(error) = save(new_port) {
            let reason = format!("保存新端口失败：{error}");
            return if has_listener {
                self.restore_port(from, new_port, reason, Ok(()), progress)
            } else {
                reject(reason)
            };
        }
        self.port = new_port;
        let started = self.start_or_attach();
        if matches!(&started.state, GatewayState::Running { .. }) {
            self.append_log(
                "switch",
                serde_json::json!({ "from": from, "to": new_port }),
            );
            return PortSwitch::Switched { from, to: new_port };
        }
        let reason = started.state.detail();
        if self.child.is_some() {
            let stopped = self.stop(StopReason::Shutdown);
            if !matches!(stopped.state, GatewayState::Stopped) {
                // Retain the current port and ownership until the managed
                // child is confirmed stopped. Restoring now can fork a
                // second child against the same persistent files.
                return PortSwitch::RestoreFailed {
                    from,
                    to: new_port,
                    reason,
                    restore_error: stopped.state.detail(),
                };
            }
        }
        let config_restore = save(from);
        self.restore_port(from, new_port, reason, config_restore, progress)
    }

    fn check_managed_child(&mut self, managed_pid: Option<u32>) -> ManagedChildCheck {
        let Some(pid) = managed_pid else {
            return ManagedChildCheck::Alive;
        };
        let Some(child) = self.child.as_mut() else {
            return ManagedChildCheck::Unknown("托管网关进程句柄已变更".to_string());
        };
        if child.id() != pid {
            return ManagedChildCheck::Unknown("托管网关进程 PID 已变更".to_string());
        }
        match child.try_wait() {
            Ok(None) => ManagedChildCheck::Alive,
            Ok(Some(_)) => ManagedChildCheck::Stopped,
            Err(error) => ManagedChildCheck::Unknown(format!("无法读取托管网关进程状态：{error}")),
        }
    }

    fn mark_managed_child_stopped(&mut self) {
        self.child = None;
        self.state = GatewayState::Stopped;
    }

    // Port ownership can change while requests drain, even at the same URL.
    fn confirm_drain_owner(&mut self, managed_pid: Option<u32>) -> DrainOwner {
        match self.check_managed_child(managed_pid) {
            ManagedChildCheck::Alive => {}
            ManagedChildCheck::Stopped => return DrainOwner::Stopped,
            ManagedChildCheck::Unknown(error) => {
                return DrainOwner::Unconfirmed {
                    child_unknown: true,
                    error,
                };
            }
        }
        let health = self.instance_health();
        match self.check_managed_child(managed_pid) {
            ManagedChildCheck::Alive => {}
            ManagedChildCheck::Stopped => return DrainOwner::Stopped,
            ManagedChildCheck::Unknown(error) => {
                return DrainOwner::Unconfirmed {
                    child_unknown: true,
                    error,
                };
            }
        }
        match health {
            Ok(()) => {
                if self.child.is_none()
                    && self.token.is_some()
                    && matches!(self.state, GatewayState::HealthTimeout { .. })
                {
                    self.state = GatewayState::Running {
                        ownership: Ownership::Attached,
                    };
                }
                DrainOwner::Confirmed
            }
            Err(error) => {
                if self.has_attachment() {
                    self.unconfirmed_attachment();
                }
                DrainOwner::Unconfirmed {
                    child_unknown: false,
                    error: format!("无法确认当前请求已经结束：旧端口未通过本机网关校验（{error}）"),
                }
            }
        }
    }

    fn confirm_drain_owner_with_retry(
        &mut self,
        lease_remaining: &mut Duration,
        managed_pid: Option<u32>,
        cancelled: &dyn Fn() -> bool,
    ) -> DrainOwner {
        // A probe can fail transiently after Wait acquired the lease. Retry only
        // inside the server-side lease window so a known owner can be cancelled;
        // an unknown instance never receives a management header.
        let mut last_unconfirmed = None;
        loop {
            if cancelled() {
                return last_unconfirmed.unwrap_or_else(|| DrainOwner::Unconfirmed {
                    child_unknown: true,
                    error: "已取消端口切换".to_string(),
                });
            }
            match self.confirm_drain_owner(managed_pid) {
                DrainOwner::Confirmed => return DrainOwner::Confirmed,
                DrainOwner::Stopped => return DrainOwner::Stopped,
                DrainOwner::Unconfirmed {
                    child_unknown: true,
                    error,
                } => {
                    return DrainOwner::Unconfirmed {
                        child_unknown: true,
                        error,
                    };
                }
                DrainOwner::Unconfirmed {
                    child_unknown,
                    error,
                } => {
                    if cancelled() || lease_remaining.is_zero() {
                        return DrainOwner::Unconfirmed {
                            child_unknown,
                            error,
                        };
                    }
                    let step = DRAIN_POLL_INTERVAL.min(*lease_remaining);
                    self.sleeper.sleep(step);
                    *lease_remaining = lease_remaining.saturating_sub(step);
                    if cancelled() || lease_remaining.is_zero() {
                        return DrainOwner::Unconfirmed {
                            child_unknown,
                            error,
                        };
                    }
                    last_unconfirmed = Some(DrainOwner::Unconfirmed {
                        child_unknown,
                        error,
                    });
                }
            }
        }
    }

    fn drain_before_switch(
        &mut self,
        new_port: u16,
        progress: &mut dyn FnMut(PortSwitchProgress),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), DrainFailure> {
        bump_status_revision(&self.base_url());
        let base = self.base_url();
        if self.child.is_none() && self.http.listener_down(&base) {
            self.state = GatewayState::Stopped;
            progress(PortSwitchProgress::Switching);
            return Ok(());
        }
        let managed_pid = match self.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(_)) => {
                    self.mark_managed_child_stopped();
                    progress(PortSwitchProgress::Switching);
                    return Ok(());
                }
                Ok(None) => Some(child.id()),
                Err(error) => {
                    return Err(DrainFailure::Unconfirmed(format!(
                        "排空状态未确认：无法读取托管网关进程状态（{error}）"
                    )));
                }
            },
            None => None,
        };
        let token = self
            .token
            .clone()
            .ok_or_else(|| DrainFailure::BeforeStop("控制令牌不可用".to_string()))?;
        let mut entropy = [0u8; 16];
        getrandom::getrandom(&mut entropy)
            .map_err(|error| DrainFailure::BeforeStop(format!("创建端口切换租约失败：{error}")))?;
        let lease = entropy
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let started = Instant::now();
        let mut previous = None;
        let mut lease_remaining = None;
        let result = loop {
            if cancelled() {
                break Err("已取消端口切换".to_string());
            }
            if started.elapsed() >= DRAIN_TIMEOUT {
                break Err("等候当前模型请求结束超时，旧端口继续服务".to_string());
            }
            match self.confirm_drain_owner(managed_pid) {
                DrainOwner::Confirmed => {}
                DrainOwner::Stopped => {
                    self.mark_managed_child_stopped();
                    progress(PortSwitchProgress::Switching);
                    return Ok(());
                }
                DrainOwner::Unconfirmed {
                    child_unknown,
                    error,
                } => {
                    if let Some(remaining) = lease_remaining.as_mut() {
                        match self.confirm_drain_owner_with_retry(remaining, managed_pid, cancelled)
                        {
                            DrainOwner::Confirmed => {
                                match self.check_managed_child(managed_pid) {
                                    ManagedChildCheck::Alive => {}
                                    ManagedChildCheck::Stopped => {
                                        self.mark_managed_child_stopped();
                                        progress(PortSwitchProgress::Switching);
                                        return Ok(());
                                    }
                                    ManagedChildCheck::Unknown(child_error) => {
                                        return Err(DrainFailure::Unconfirmed(
                                            unconfirmed_drain_reason(
                                                "旧网关已取得排空租约，但无法确认其归属",
                                                &child_error,
                                            ),
                                        ));
                                    }
                                }
                                match self.http.port_switch_drain(
                                    &base,
                                    &token,
                                    &lease,
                                    DrainAction::Cancel,
                                ) {
                                    Ok(0) => return Err(DrainFailure::BeforeStop(error)),
                                    Ok(_) => {
                                        return Err(DrainFailure::Unconfirmed(
                                            unconfirmed_drain_reason(
                                                "旧网关可能仍在排空，取消排空未返回预期状态",
                                                "网关未返回 accepting",
                                            ),
                                        ));
                                    }
                                    Err(cancel_error) => {
                                        return Err(DrainFailure::Unconfirmed(
                                            unconfirmed_drain_reason(
                                                "旧网关可能仍在排空，取消排空未获确认",
                                                &cancel_error,
                                            ),
                                        ));
                                    }
                                }
                            }
                            DrainOwner::Stopped => {
                                self.mark_managed_child_stopped();
                                progress(PortSwitchProgress::Switching);
                                return Ok(());
                            }
                            DrainOwner::Unconfirmed {
                                error: retry_error, ..
                            } => {
                                return Err(DrainFailure::Unconfirmed(unconfirmed_drain_reason(
                                    "旧网关已取得排空租约，但无法确认其归属",
                                    &retry_error,
                                )));
                            }
                        }
                    }
                    if child_unknown {
                        return Err(DrainFailure::Unconfirmed(format!(
                            "排空状态未确认：{error}"
                        )));
                    }
                    return Err(DrainFailure::BeforeStop(error));
                }
            }
            if cancelled() {
                break Err("已取消端口切换".to_string());
            }
            match self.check_managed_child(managed_pid) {
                ManagedChildCheck::Alive => {}
                ManagedChildCheck::Stopped => {
                    self.mark_managed_child_stopped();
                    progress(PortSwitchProgress::Switching);
                    return Ok(());
                }
                ManagedChildCheck::Unknown(child_error) => {
                    return Err(DrainFailure::Unconfirmed(if lease_remaining.is_some() {
                        unconfirmed_drain_reason(
                            "旧网关已取得排空租约，但无法确认其归属",
                            &child_error,
                        )
                    } else {
                        format!("排空状态未确认：{child_error}")
                    }));
                }
            }
            match self
                .http
                .port_switch_drain(&base, &token, &lease, DrainAction::Wait)
            {
                Ok(0) => {
                    lease_remaining = Some(DRAIN_LEASE_TTL);
                    break port_available(new_port);
                }
                Ok(in_flight) => {
                    lease_remaining = Some(DRAIN_LEASE_TTL);
                    if previous != Some(in_flight) {
                        previous = Some(in_flight);
                        progress(PortSwitchProgress::Waiting { in_flight });
                    }
                    self.sleeper.sleep(DRAIN_POLL_INTERVAL);
                    if let Some(remaining) = lease_remaining.as_mut() {
                        *remaining = remaining.saturating_sub(DRAIN_POLL_INTERVAL);
                    }
                }
                Err(error) => break Err(format!("无法确认当前请求已经结束：{error}")),
            }
        };
        if result.is_ok() && !cancelled() {
            progress(PortSwitchProgress::Switching);
        }
        // Recheck after the progress callback and immediately before sending
        // either action. Even cancelling a lease sends the control token.
        match self.confirm_drain_owner(managed_pid) {
            DrainOwner::Confirmed => {}
            DrainOwner::Stopped => {
                self.mark_managed_child_stopped();
                progress(PortSwitchProgress::Switching);
                return Ok(());
            }
            DrainOwner::Unconfirmed {
                child_unknown,
                error,
            } => {
                if let Some(remaining) = lease_remaining.as_mut() {
                    match self.confirm_drain_owner_with_retry(remaining, managed_pid, cancelled) {
                        DrainOwner::Confirmed => {}
                        DrainOwner::Stopped => {
                            self.mark_managed_child_stopped();
                            progress(PortSwitchProgress::Switching);
                            return Ok(());
                        }
                        DrainOwner::Unconfirmed {
                            error: retry_error, ..
                        } => {
                            return Err(DrainFailure::Unconfirmed(unconfirmed_drain_reason(
                                "旧网关已取得排空租约，但无法确认其归属",
                                &retry_error,
                            )));
                        }
                    }
                } else if child_unknown {
                    return Err(DrainFailure::Unconfirmed(format!(
                        "排空状态未确认：{error}"
                    )));
                } else {
                    return Err(DrainFailure::BeforeStop(error));
                }
            }
        }
        if result.is_err() || cancelled() {
            let reason = result.err().unwrap_or_else(|| "已取消端口切换".to_string());
            match self.check_managed_child(managed_pid) {
                ManagedChildCheck::Alive => {}
                ManagedChildCheck::Stopped => {
                    self.mark_managed_child_stopped();
                    progress(PortSwitchProgress::Switching);
                    return Ok(());
                }
                ManagedChildCheck::Unknown(child_error) => {
                    return Err(DrainFailure::Unconfirmed(if lease_remaining.is_some() {
                        unconfirmed_drain_reason(
                            "旧网关已取得排空租约，但无法确认其归属",
                            &child_error,
                        )
                    } else {
                        format!("排空状态未确认：{child_error}")
                    }));
                }
            }
            match self
                .http
                .port_switch_drain(&base, &token, &lease, DrainAction::Cancel)
            {
                Ok(0) => {}
                Ok(_) => {
                    return Err(DrainFailure::Unconfirmed(unconfirmed_drain_reason(
                        "旧网关可能仍在排空，取消排空未返回预期状态",
                        "网关未返回 accepting",
                    )));
                }
                Err(cancel_error) => {
                    return Err(DrainFailure::Unconfirmed(unconfirmed_drain_reason(
                        "旧网关可能仍在排空，取消排空未获确认",
                        &cancel_error,
                    )));
                }
            }
            return Err(DrainFailure::BeforeStop(reason));
        }
        match self.check_managed_child(managed_pid) {
            ManagedChildCheck::Alive => {}
            ManagedChildCheck::Stopped => {
                self.mark_managed_child_stopped();
                progress(PortSwitchProgress::Switching);
                return Ok(());
            }
            ManagedChildCheck::Unknown(child_error) => {
                return Err(DrainFailure::Unconfirmed(unconfirmed_drain_reason(
                    "旧网关已取得排空租约，但无法确认其归属",
                    &child_error,
                )));
            }
        }
        let commit = self
            .http
            .port_switch_drain(&base, &token, &lease, DrainAction::Commit);
        if let Err(commit_error) = commit {
            // A lost reply can mean that the previous listener already stopped.
            // Never send cleanup to a replacement, or force-kill on ambiguity.
            match self.confirm_drain_owner(managed_pid) {
                DrainOwner::Confirmed => {
                    match self.check_managed_child(managed_pid) {
                        ManagedChildCheck::Alive => {}
                        ManagedChildCheck::Stopped => {
                            self.mark_managed_child_stopped();
                            return Ok(());
                        }
                        ManagedChildCheck::Unknown(child_error) => {
                            return Err(DrainFailure::Unconfirmed(unconfirmed_drain_reason(
                                "旧网关已取得排空租约，但无法确认其归属",
                                &child_error,
                            )));
                        }
                    }
                    match self
                        .http
                        .port_switch_drain(&base, &token, &lease, DrainAction::Cancel)
                    {
                        Ok(0) => {
                            return Err(DrainFailure::BeforeStop(format!(
                                "端口切换提交未确认，已取消排空：{commit_error}"
                            )));
                        }
                        Ok(_) | Err(_) => {}
                    }
                }
                DrainOwner::Stopped => {
                    self.mark_managed_child_stopped();
                    return Ok(());
                }
                DrainOwner::Unconfirmed {
                    child_unknown: true,
                    error,
                } => {
                    return Err(DrainFailure::Unconfirmed(format!("停止未确认：{error}")));
                }
                DrainOwner::Unconfirmed { .. } => {}
            }
            // A lost Commit reply is ambiguous: observe the listener or managed
            // child with a bounded stop wait and never send Cancel to an
            // instance whose ownership could not be confirmed.
            let stopped =
                self.wait_until_stopped(StopReason::PortSwitch, Some(commit_error), false);
            return if matches!(stopped.state, GatewayState::Stopped) {
                Ok(())
            } else {
                Err(DrainFailure::Unconfirmed(format!(
                    "停止未确认：{}",
                    stopped.state.detail()
                )))
            };
        }
        let stopped = self.wait_until_stopped(StopReason::PortSwitch, None, true);
        if matches!(stopped.state, GatewayState::Stopped) {
            Ok(())
        } else {
            Err(DrainFailure::Unconfirmed(format!(
                "停止未确认：{}",
                stopped.state.detail()
            )))
        }
    }

    fn restore_port(
        &mut self,
        from: u16,
        to: u16,
        reason: String,
        config_restore: Result<(), String>,
        progress: &mut dyn FnMut(PortSwitchProgress),
    ) -> PortSwitch {
        bump_status_revision(&self.base_url());
        progress(PortSwitchProgress::Restoring);
        if let Some(child) = self.child.as_mut() {
            // The listener can close before its process exits. Keep ownership
            // until exit is confirmed before reusing the same state files.
            let stopped = match child.try_wait() {
                Ok(Some(_)) => Ok(()),
                Ok(None) => self.force_kill(),
                Err(error) => Err(error),
            };
            if let Err(error) = stopped {
                let restore_error = format!("无法确认旧网关已停止：{error}");
                self.state = GatewayState::StopFailed {
                    reason: restore_error.clone(),
                };
                return PortSwitch::RestoreFailed {
                    from,
                    to,
                    reason,
                    restore_error,
                };
            }
            self.child = None;
        }
        self.port = from;
        let restored = self.start_or_attach();
        if matches!(&restored.state, GatewayState::Running { .. }) {
            if let Err(error) = config_restore {
                return PortSwitch::RestoreFailed {
                    from,
                    to,
                    reason,
                    restore_error: format!("恢复原端口配置失败：{error}"),
                };
            }
            self.append_log(
                "switch_restored",
                serde_json::json!({ "from": from, "to": to, "reason": reason }),
            );
            return PortSwitch::Restored { from, to, reason };
        }
        let mut restore_error = restored.state.detail();
        if let Err(error) = config_restore {
            restore_error.push_str(&format!("；恢复原端口配置失败：{error}"));
        }
        self.append_log(
            "switch_restore_failed",
            serde_json::json!({
                "from": from,
                "to": to,
                "reason": reason,
                "restore_error": restore_error,
            }),
        );
        PortSwitch::RestoreFailed {
            from,
            to,
            reason,
            restore_error,
        }
    }

    fn stderr_tail(&self) -> String {
        let text = crate::tail::read_tail(&self.paths.stderr_log, 8192).unwrap_or_default();
        let text = self.redact(text);
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        if lines.is_empty() {
            return format!("（stderr 为空，日志 {}）", self.paths.stderr_log.display());
        }
        let start = lines.len().saturating_sub(5);
        lines[start..].join(" | ")
    }

    /// Removes the control token, account and password from any surfaced text.
    fn redact(&self, text: String) -> String {
        let mut text = match &self.token {
            Some(token) => text.replace(token.expose(), "<redacted>"),
            None => text,
        };
        if let Some(credentials) = &self.credentials {
            if !credentials.account.is_empty() {
                text = text.replace(&credentials.account, "<redacted>");
            }
            if !credentials.password.is_empty() {
                text = text.replace(&credentials.password, "<redacted>");
            }
        }
        text
    }

    fn append_log(&self, event: &str, fields: serde_json::Value) {
        use std::io::Write;

        let mut row = serde_json::json!({
            "time": chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            "event": event,
        });
        if let (Some(row), serde_json::Value::Object(fields)) = (row.as_object_mut(), fields) {
            for (key, value) in fields {
                row.insert(key, value);
            }
        }
        let mut text = row.to_string();
        text = self.redact(text);
        text.push('\n');
        if let Some(parent) = self.paths.supervision_log.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = um_gateway::retention_lock::RetentionLock::acquire(&self.paths.supervision_log)
            .and_then(|_lock| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.paths.supervision_log)
                    .map_err(|error| format!("{error}"))
                    .and_then(|mut file| {
                        file.write_all(text.as_bytes())
                            .map_err(|error| format!("{error}"))
                    })
            });
    }
}

/// Returns whether `port` is reserved for the desktop app or its production roles.
pub fn desktop_port_reserved(port: u16) -> bool {
    matches!(
        port,
        0 | 5173 | 5901 | 8000..=8009 | 8090..=8119 | 8300..=8399 | 18096
    )
}

/// Checks whether a loopback port can be bound right now.
pub fn port_available(port: u16) -> Result<(), String> {
    match std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
        Ok(listener) => {
            drop(listener);
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            Err(format!("127.0.0.1:{port} 已被占用"))
        }
        Err(error) => Err(format!("无法检查 127.0.0.1:{port}：{error}")),
    }
}

/// Stops the instance before the app exits.
pub fn quit_app(supervisor: &mut GatewaySupervisor, quit: &mut dyn FnMut()) -> GatewayStatus {
    let status = supervisor.stop(StopReason::UserRequested);
    quit();
    status
}

mod protection;
pub(crate) use protection::Drain;

pub(crate) mod change;
pub mod update;
