use std::path::Path;

use um_desktop::account::Credentials;
use um_desktop::config::DEFAULT_MODEL_API_PORT;
use um_desktop::gateway::{
    ensure_control_token, gateway_args, gateway_env, resolve_gateway_binary, BinaryError,
    GatewayProgram, GatewaySetupFailure, GatewayStartFailure, InstancePaths, DEFAULT_INSTANCE_PORT,
    GOVERNED_PORTS, TEST_INSTANCE_PORT, UPSTREAM_BASE_URL,
};

mod common;
#[path = "common/gateway_ports.rs"]
mod gateway_ports;
use common::TempDir;
use gateway_ports::{free_port, occupied_port};

#[test]
fn default_instance_port_is_7999_and_test_instance_is_7998() {
    assert_eq!(DEFAULT_INSTANCE_PORT, 7999);
    assert_eq!(DEFAULT_INSTANCE_PORT, DEFAULT_MODEL_API_PORT);
    assert_eq!(TEST_INSTANCE_PORT, 7998);
    assert_eq!(GOVERNED_PORTS, [8000, 8001, 8002, 8003]);
    assert_eq!(UPSTREAM_BASE_URL, "https://chat.genai.um.edu.mo");
}

#[test]
fn dynamic_port_selection_skips_production_and_desktop_reserved_ports() {
    let accepted: Vec<u16> = [
        0, 5173, 5901, 7996, 7999, 8000, 8009, 8090, 8119, 8300, 8399, 18096,
    ]
    .into_iter()
    .filter(|port| gateway_ports::is_usable_test_port(*port))
    .collect();
    assert!(accepted.is_empty(), "保留端口被当作可用端口：{accepted:?}");

    let selected = gateway_ports::select_test_port([
        (8090, "8090"),
        (8300, "8300"),
        (18096, "18096"),
        (7996, "7996"),
        (7999, "7999"),
        (49152, "49152"),
    ]);
    assert_eq!(selected, Ok((49152, "49152")));

    let sequential = (8300..=8400).map(|port| (port, port));
    assert_eq!(
        gateway_ports::select_test_port(sequential),
        Ok((8400, 8400))
    );
}

#[test]
fn dynamic_port_selection_has_a_bounded_failure_diagnostic() {
    let attempts = gateway_ports::MAX_PORT_ATTEMPTS;
    // The next candidate would succeed if the selector exceeded its budget.
    let candidates = std::iter::repeat((8090, ()))
        .take(attempts)
        .chain([(49152, ())]);
    let error =
        gateway_ports::select_test_port(candidates).expect_err("all reserved candidates must fail");
    assert!(error.contains(&attempts.to_string()), "{error}");
    assert!(error.contains("127.0.0.1:8090"), "{error}");
}

#[test]
fn instance_paths_live_under_the_app_data_directory() {
    let root = Path::new(r"C:\Users\someone\AppData\Local\Chat2API");
    let paths = InstancePaths::under(root);
    assert_eq!(paths.instance_dir, root.join("instance"));
    assert_eq!(
        paths.control_token,
        root.join("instance").join("admin-control-token")
    );
    assert_eq!(paths.token, root.join("instance").join("token.json"));
    assert_eq!(paths.profile_dir, root.join("instance").join("profile"));
    assert_eq!(
        paths.auth_state,
        root.join("instance").join("auth-state.json")
    );
    assert_eq!(
        paths.login_history,
        root.join("instance").join("login-history.jsonl")
    );
    assert_eq!(paths.usage_log, root.join("instance").join("usage.jsonl"));
    assert_eq!(paths.service_log, root.join("instance").join("gateway.log"));
    assert_eq!(
        paths.upstream_faults,
        root.join("instance").join("upstream-faults.json")
    );
    assert_eq!(
        paths.stderr_log,
        root.join("instance").join("gateway-stderr.log")
    );
    assert_eq!(paths.supervision_log, root.join("logs").join("desktop.log"));
    assert_eq!(paths.base_url(7999), "http://127.0.0.1:7999");
}

#[test]
fn control_token_is_generated_once_and_stays_redacted() {
    let dir = TempDir::new("gateway-token");
    let path = dir.path().join("instance").join("admin-control-token");
    let first = ensure_control_token(&path).expect("generate token");
    let raw = std::fs::read_to_string(&path).expect("read token file");
    assert_eq!(raw.trim(), first.expose());
    assert_eq!(first.expose().len(), 64);
    assert!(first.expose().bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert!(!format!("{first:?}").contains(first.expose()));
    let second = ensure_control_token(&path).expect("reuse token");
    assert_eq!(first.expose(), second.expose());
}

#[test]
fn empty_or_malformed_control_tokens_are_rejected() {
    let dir = TempDir::new("gateway-token-bad");
    let path = dir.path().join("instance").join("admin-control-token");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "  \n").unwrap();
    let error = ensure_control_token(&path).expect_err("empty token");
    assert!(error.contains("为空"), "{error}");
    std::fs::write(&path, "not-a-token").unwrap();
    let error = ensure_control_token(&path).expect_err("malformed token");
    assert!(error.contains("格式"), "{error}");
}

#[test]
fn gateway_args_pin_the_instance_cli_contract() {
    let root = Path::new(r"C:\Users\someone\AppData\Local\Chat2API");
    let paths = InstancePaths::under(root);
    let args = gateway_args(7999, &paths);
    let rendered: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        rendered,
        vec![
            "--mode".to_string(),
            "production".to_string(),
            "--desktop-instance".to_string(),
            "--port".to_string(),
            "7999".to_string(),
            "--role".to_string(),
            "local".to_string(),
            "--upstream-base-url".to_string(),
            "https://chat.genai.um.edu.mo".to_string(),
            "--control-token-file".to_string(),
            paths.control_token.to_string_lossy().into_owned(),
            "--usage-log".to_string(),
            paths.usage_log.to_string_lossy().into_owned(),
            "--service-log".to_string(),
            paths.service_log.to_string_lossy().into_owned(),
            "--token-file".to_string(),
            paths.token.to_string_lossy().into_owned(),
            "--profile-dir".to_string(),
            paths.profile_dir.to_string_lossy().into_owned(),
            "--auth-state-file".to_string(),
            paths.auth_state.to_string_lossy().into_owned(),
            "--capture-dir".to_string(),
            paths.capture_dir.to_string_lossy().into_owned(),
            "--capture-retention-hours".to_string(),
            "24".to_string(),
        ]
    );
    assert!(
        !rendered.iter().any(|arg| arg == "--login-history-file"),
        "the gateway CLI has no --login-history-file flag"
    );
}

#[test]
fn gateway_env_carries_the_login_history_path() {
    let root = Path::new(r"C:\Users\someone\AppData\Local\Chat2API");
    let paths = InstancePaths::under(root);
    let env = gateway_env(&paths, None);
    assert_eq!(env.len(), 2);
    assert_eq!(env[0].0, "CHAT2API_LOGIN_HISTORY_FILE");
    assert_eq!(
        env[0].1,
        root.join("instance")
            .join("login-history.jsonl")
            .into_os_string()
    );
    assert_eq!(env[1].0, "CHAT2API_UPSTREAM_FAULT_LOG");
    assert_eq!(
        env[1].1,
        root.join("instance")
            .join("upstream-faults.json")
            .into_os_string()
    );
}

#[test]
fn gateway_env_injects_the_saved_credentials() {
    let root = Path::new(r"C:\Users\someone\AppData\Local\Chat2API");
    let paths = InstancePaths::under(root);
    let credentials = Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "super-secret".to_string(),
    };
    let env = gateway_env(&paths, Some(&credentials));
    let account = env
        .iter()
        .find(|(key, _)| key == "CHAT2API_UM_ACCOUNT")
        .expect("account env");
    assert_eq!(account.1, "someone@um.edu.mo");
    let password = env
        .iter()
        .find(|(key, _)| key == "CHAT2API_UM_PASSWORD")
        .expect("password env");
    assert_eq!(password.1, "super-secret");
}

#[test]
fn gateway_env_without_credentials_does_not_set_them() {
    let root = Path::new(r"C:\Users\someone\AppData\Local\Chat2API");
    let paths = InstancePaths::under(root);
    let env = gateway_env(&paths, None);
    assert!(!env
        .iter()
        .any(|(key, _)| key == "CHAT2API_UM_ACCOUNT" || key == "CHAT2API_UM_PASSWORD"));
}

fn write_executable_fixture(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).expect("write executable fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .expect("set fixture execute permission");
    }
}

#[test]
fn resolve_prefers_the_env_override() {
    let dir = TempDir::new("gateway-resolve-env");
    let app_dir = dir.path().join("app");
    let override_path = dir.path().join("custom-gateway.exe");
    std::fs::create_dir_all(&app_dir).unwrap();
    write_executable_fixture(&app_dir.join("um-gateway.exe"), b"app");
    write_executable_fixture(&override_path, b"override");
    let program =
        resolve_gateway_binary(Some(override_path.clone()), &app_dir).expect("env override wins");
    assert_eq!(program, GatewayProgram::plain(override_path));
}

#[test]
fn resolve_reports_a_missing_env_override_instead_of_falling_back() {
    let dir = TempDir::new("gateway-resolve-missing-env");
    let app_dir = dir.path().join("app");
    std::fs::create_dir_all(&app_dir).unwrap();
    write_executable_fixture(&app_dir.join("um-gateway.exe"), b"app");
    let override_path = dir.path().join("missing-gateway.exe");
    match resolve_gateway_binary(Some(override_path.clone()), &app_dir) {
        Err(BinaryError::Missing { source, path }) => {
            assert_eq!(source, "UM_DESKTOP_GATEWAY_BIN");
            assert_eq!(path, override_path);
        }
        other => panic!("a missing override must be reported, got {other:?}"),
    }
}

#[test]
fn resolve_prefers_the_app_directory_then_the_dev_fallback() {
    let dir = TempDir::new("gateway-resolve-order");
    let repo = dir.path().join("repo");
    let app_dir = repo.join("desktop").join("target").join("release");
    let dev_binary = repo
        .join("rust")
        .join("target")
        .join("release")
        .join("um-gateway-candidate.exe");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::create_dir_all(dev_binary.parent().unwrap()).unwrap();
    write_executable_fixture(&dev_binary, b"dev");

    let program = resolve_gateway_binary(None, &app_dir).expect("dev fallback");
    assert_eq!(program, GatewayProgram::plain(dev_binary));

    let app_binary = app_dir.join("um-gateway.exe");
    write_executable_fixture(&app_binary, b"app");
    let program = resolve_gateway_binary(None, &app_dir).expect("app binary");
    assert_eq!(program, GatewayProgram::plain(app_binary));
}

#[test]
fn resolve_reports_a_non_executable_app_binary() {
    let dir = TempDir::new("gateway-resolve-not-executable");
    let app_dir = dir.path().join("app");
    std::fs::create_dir_all(app_dir.join("um-gateway.exe")).unwrap();
    match resolve_gateway_binary(None, &app_dir) {
        Err(BinaryError::NotExecutable { path, reason }) => {
            assert!(path.ends_with("um-gateway.exe"));
            assert!(reason.contains("普通文件"), "{reason}");
        }
        other => panic!("a non-executable app binary must be reported, got {other:?}"),
    }
}

#[test]
fn resolve_reports_every_tried_path() {
    let dir = TempDir::new("gateway-resolve-none");
    let app_dir = dir.path().join("app");
    std::fs::create_dir_all(&app_dir).unwrap();
    match resolve_gateway_binary(None, &app_dir) {
        Err(BinaryError::NotFound { tried }) => {
            assert!(tried.iter().any(|path| path.ends_with("um-gateway.exe")));
            assert!(tried
                .iter()
                .any(|path| path.ends_with("um-gateway-candidate.exe")));
        }
        other => panic!("no gateway binary must be reported, got {other:?}"),
    }
}

#[test]
fn instance_directories_are_created_before_start() {
    let dir = TempDir::new("gateway-dirs");
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().expect("create instance dirs");
    assert!(paths.instance_dir.is_dir());
    assert!(paths.profile_dir.is_dir());
    assert!(paths.supervision_log.parent().unwrap().is_dir());
}

#[test]
fn supervisor_status_reads_do_not_bump_the_revision() {
    let dir = TempDir::new("gateway-status-revision");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let other = world.supervisor(&dir, 7996);
    let same_port = world.supervisor(&dir, 7997);
    let before = supervisor.status_revision().current();
    let same_port_before = same_port.status_revision().current();
    let other_before = other.status_revision().current();
    let _ = supervisor.status();
    assert_eq!(supervisor.status_revision().current(), before);
    let _ = supervisor.start_or_attach();
    assert!(supervisor.status_revision().current() > before);
    assert_eq!(other.status_revision().current(), other_before);
    assert_eq!(same_port.status_revision().current(), same_port_before);
}

#[test]
fn only_a_running_status_at_the_same_address_confirms_the_listener() {
    let dir = TempDir::new("gateway-running-address");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let status = supervisor.start_or_attach();
    assert!(status.confirms_running_at("http://127.0.0.1:7997"));
    assert!(!status.confirms_running_at("http://127.0.0.1:7996"));
    let mut mismatched_port = status.clone();
    mismatched_port.port = 7998;
    assert!(!mismatched_port.confirms_running_at("http://127.0.0.1:7997"));
    let mut port_zero = status.clone();
    port_zero.port = 0;
    port_zero.base_url = "http://127.0.0.1:0".to_string();
    assert!(!port_zero.confirms_running_at("http://127.0.0.1:0"));
    let mut no_port = status.clone();
    no_port.port = 0;
    no_port.base_url = "http://127.0.0.1".to_string();
    assert!(!no_port.confirms_running_at("http://127.0.0.1"));
    let mut foreign = status.clone();
    foreign.base_url = "http://192.0.2.1:7997".to_string();
    assert!(!foreign.confirms_running_at("http://192.0.2.1:7997"));

    let stopped = supervisor.stop(StopReason::UserRequested);
    assert!(!stopped.confirms_running_at("http://127.0.0.1:7997"));
}

#[test]
fn restart_after_missing_binary_resolves_the_installed_program() {
    let dir = TempDir::new("gateway-resolve-recovery");
    let world = FakeWorld::new();
    let app_dir = TempDir::new("gateway-resolve-app");
    let program = resolve_gateway_binary(None, app_dir.path());
    assert!(matches!(&program, Err(BinaryError::NotFound { .. })));
    let mut supervisor = world.supervisor_with_program(&dir, 7997, program);
    let resolver_dir = app_dir.path().to_path_buf();
    supervisor.set_program_resolver(move || resolve_gateway_binary(None, &resolver_dir));
    let missing = supervisor.start_or_attach();
    assert!(matches!(
        missing.state,
        GatewayState::SetupFailed {
            kind: GatewaySetupFailure::MissingBinary,
            ..
        }
    ));
    assert_eq!(world.launcher.spawn_count(), 0);

    let binary = app_dir.path().join("um-gateway.exe");
    std::fs::write(&binary, b"fixture gateway").expect("install fixture binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
            .expect("executable fixture");
    }

    let recovered = supervisor.restart(StopReason::UserRequested);
    assert_eq!(
        recovered.state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn a_profile_directory_file_reports_the_profile_directory_failure() {
    let dir = TempDir::new("gateway-profile-directory-failure");
    let paths = InstancePaths::under(dir.path());
    std::fs::create_dir_all(&paths.instance_dir).expect("create instance directory");
    std::fs::write(&paths.profile_dir, b"occupied").expect("occupy profile path");

    let error = paths
        .ensure_dirs()
        .expect_err("profile directory must fail");
    assert!(error.contains("创建资料目录失败"), "{error}");
}

#[cfg(windows)]
mod windows_acl {
    use um_desktop::gateway::ensure_control_token;

    use super::TempDir;

    #[test]
    fn control_token_acl_is_restricted_to_current_user() {
        let dir = TempDir::new("gateway-token-acl");
        let path = dir.path().join("instance").join("admin-control-token");
        ensure_control_token(&path).expect("generate token");
        let (ace_count, only_current_user) = super::common::acl_ace_count(&path);
        assert_eq!(ace_count, 1, "control token must carry one ACE");
        assert!(only_current_user, "the only ACE must be the current user");
    }
}

// ---------------------------------------------------------------------------
// Supervisor seam: a fake HTTP edge and a fake process launcher.
// ---------------------------------------------------------------------------

use std::collections::VecDeque;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use um_desktop::gateway::{
    quit_app, ChildProcess, DrainAction, GatewayHttp, GatewayState, GatewaySupervisor, HttpGateway,
    Ownership, PortSwitch, PortSwitchProgress, ProcessExit, ProcessLauncher, Sleeper, StopReason,
    SystemLauncher, ThreadSleeper,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpawnRecord {
    program: PathBuf,
    prefix_args: Vec<OsString>,
    args: Vec<String>,
    envs: Vec<(String, String)>,
    stderr_log: PathBuf,
}

struct FakeProcessState {
    pid: u32,
    exit: Option<ProcessExit>,
    try_wait_error: Option<String>,
    killed: bool,
    kill_fails: bool,
    try_wait_calls: usize,
}

impl Default for FakeProcessState {
    fn default() -> Self {
        Self {
            pid: 4242,
            exit: None,
            try_wait_error: None,
            killed: false,
            kill_fails: false,
            try_wait_calls: 0,
        }
    }
}

struct FakeProcess {
    state: Arc<Mutex<FakeProcessState>>,
}

impl ChildProcess for FakeProcess {
    fn id(&self) -> u32 {
        self.state.lock().unwrap().pid
    }

    fn try_wait(&mut self) -> Result<Option<ProcessExit>, String> {
        let mut state = self.state.lock().unwrap();
        state.try_wait_calls += 1;
        if let Some(error) = state.try_wait_error.clone() {
            return Err(error);
        }
        Ok(state.exit)
    }

    fn kill(&mut self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.kill_fails {
            return Err("fixture: process cannot be stopped".into());
        }
        state.killed = true;
        state.exit = Some(ProcessExit { code: Some(-1) });
        Ok(())
    }
}

#[derive(Default)]
struct FakeLauncher {
    records: Mutex<Vec<SpawnRecord>>,
    processes: Arc<Mutex<Vec<Arc<Mutex<FakeProcessState>>>>>,
    http: Mutex<Option<Arc<FakeHttp>>>,
    fail_spawn_ports: Mutex<HashMap<u16, ProcessExit>>,
    stderr_text: Mutex<Option<String>>,
}

impl FakeLauncher {
    fn attach_http(&self, http: Arc<FakeHttp>) {
        *self.http.lock().unwrap() = Some(http);
    }

    fn spawn_count(&self) -> usize {
        self.records.lock().unwrap().len()
    }

    fn record(&self, index: usize) -> SpawnRecord {
        self.records.lock().unwrap()[index].clone()
    }

    fn process(&self, index: usize) -> Arc<Mutex<FakeProcessState>> {
        Arc::clone(&self.processes.lock().unwrap()[index])
    }

    fn fail_spawn_on(&self, port: u16, code: i32) {
        self.fail_spawn_ports
            .lock()
            .unwrap()
            .insert(port, ProcessExit { code: Some(code) });
    }

    fn set_stderr_text(&self, text: &str) {
        *self.stderr_text.lock().unwrap() = Some(text.to_string());
    }

    fn spawn_inner(
        &self,
        program: &GatewayProgram,
        args: &[OsString],
        envs: &[(OsString, OsString)],
        stderr_log: &Path,
    ) -> Result<Box<dyn ChildProcess>, String> {
        let rendered: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let port = rendered
            .windows(2)
            .find(|pair| pair[0] == "--port")
            .and_then(|pair| pair[1].parse::<u16>().ok())
            .unwrap_or(0);
        let rendered_envs: Vec<(String, String)> = envs
            .iter()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.to_string_lossy().into_owned(),
                )
            })
            .collect();
        self.records.lock().unwrap().push(SpawnRecord {
            program: program.program.clone(),
            prefix_args: program.prefix_args.clone(),
            args: rendered,
            envs: rendered_envs,
            stderr_log: stderr_log.to_path_buf(),
        });
        std::fs::write(
            stderr_log,
            self.stderr_text
                .lock()
                .unwrap()
                .as_deref()
                .unwrap_or("fake gateway stderr\n"),
        )
        .ok();
        if let Some(http) = self.http.lock().unwrap().as_ref() {
            http.mark_spawned(port);
        }
        let exit = self.fail_spawn_ports.lock().unwrap().get(&port).copied();
        let state = Arc::new(Mutex::new(FakeProcessState {
            exit,
            ..Default::default()
        }));
        self.processes.lock().unwrap().push(Arc::clone(&state));
        Ok(Box::new(FakeProcess { state }))
    }
}

struct FakeHttp {
    pending_health: AtomicBool,
    pending_health_checks: AtomicUsize,
    unconfirmed: AtomicBool,
    unconfirmed_port: Mutex<Option<u16>>,
    fail_ports: Mutex<HashSet<u16>>,
    healthy: Mutex<HashMap<u16, bool>>,
    shutdown_calls: Mutex<Vec<u16>>,
    health_calls: AtomicUsize,
    shutdown_keeps_healthy: AtomicBool,
    shutdown_stops_processes: AtomicBool,
    drain_calls: Mutex<Vec<DrainAction>>,
    drain_counts: Mutex<VecDeque<usize>>,
    drain_error: Mutex<Option<String>>,
    lose_drain_reply: Mutex<Option<DrainAction>>,
    listener_down_after: AtomicUsize,
    after_health: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    processes: Arc<Mutex<Vec<Arc<Mutex<FakeProcessState>>>>>,
}

impl FakeHttp {
    fn new(processes: Arc<Mutex<Vec<Arc<Mutex<FakeProcessState>>>>>) -> Self {
        Self {
            pending_health: AtomicBool::new(false),
            pending_health_checks: AtomicUsize::new(0),
            unconfirmed: AtomicBool::new(false),
            unconfirmed_port: Mutex::new(None),
            fail_ports: Mutex::new(HashSet::new()),
            healthy: Mutex::new(HashMap::new()),
            shutdown_calls: Mutex::new(Vec::new()),
            health_calls: AtomicUsize::new(0),
            shutdown_keeps_healthy: AtomicBool::new(false),
            shutdown_stops_processes: AtomicBool::new(true),
            drain_calls: Mutex::new(Vec::new()),
            drain_counts: Mutex::new(VecDeque::new()),
            drain_error: Mutex::new(None),
            lose_drain_reply: Mutex::new(None),
            listener_down_after: AtomicUsize::new(usize::MAX),
            after_health: Mutex::new(None),
            processes,
        }
    }

    fn fail_drain(&self, reason: &str) {
        *self.drain_error.lock().unwrap() = Some(reason.to_string());
    }

    fn fail_port(&self, port: u16) {
        self.fail_ports.lock().unwrap().insert(port);
    }

    fn stop_listener_after(&self, checks: usize) {
        self.listener_down_after.store(checks, Ordering::SeqCst);
    }

    fn after_next_health(&self, hook: impl FnOnce() + Send + 'static) {
        *self.after_health.lock().unwrap() = Some(Box::new(hook));
    }

    fn healthy_instance(&self, port: u16) {
        self.healthy.lock().unwrap().insert(port, true);
    }

    fn mark_spawned(&self, port: u16) {
        let healthy = !self.fail_ports.lock().unwrap().contains(&port);
        self.healthy.lock().unwrap().insert(port, healthy);
    }

    fn health_calls(&self) -> usize {
        self.health_calls.load(Ordering::SeqCst)
    }

    fn shutdown_calls(&self) -> Vec<u16> {
        self.shutdown_calls.lock().unwrap().clone()
    }

    fn keep_healthy_after_shutdown(&self) {
        self.shutdown_keeps_healthy.store(true, Ordering::SeqCst);
    }

    fn keep_process_after_shutdown(&self) {
        self.shutdown_stops_processes.store(false, Ordering::SeqCst);
    }

    fn port_of(base_url: &str) -> u16 {
        base_url
            .rsplit(':')
            .next()
            .and_then(|port| port.trim_end_matches('/').parse().ok())
            .unwrap_or(0)
    }
}

impl GatewayHttp for FakeHttp {
    fn instance_health(
        &self,
        base_url: &str,
        token: &um_desktop::gateway::ControlToken,
    ) -> Result<(), String> {
        assert_eq!(token.expose().len(), 64);
        self.health(base_url)?;
        let port = Self::port_of(base_url);
        if self.unconfirmed.load(Ordering::SeqCst)
            || *self.unconfirmed_port.lock().unwrap() == Some(port)
            || self.pending_health.swap(false, Ordering::SeqCst)
            || self
                .pending_health_checks
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                    count.checked_sub(1)
                })
                .is_ok()
        {
            return Err("fixture: unconfirmed instance".into());
        }
        let hook = self.after_health.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        Ok(())
    }

    fn health(&self, base_url: &str) -> Result<(), String> {
        self.health_calls.fetch_add(1, Ordering::SeqCst);
        let port = Self::port_of(base_url);
        if self.fail_ports.lock().unwrap().contains(&port) {
            return Err(format!("127.0.0.1:{port}: connection refused"));
        }
        match self.healthy.lock().unwrap().get(&port).copied() {
            Some(true) => Ok(()),
            _ => Err(format!("127.0.0.1:{port}: status=stopped")),
        }
    }

    fn shutdown(
        &self,
        base_url: &str,
        token: &um_desktop::gateway::ControlToken,
    ) -> Result<(), String> {
        let port = Self::port_of(base_url);
        assert_eq!(token.expose().len(), 64, "shutdown must carry the token");
        self.shutdown_calls.lock().unwrap().push(port);
        if !self.shutdown_keeps_healthy.load(Ordering::SeqCst) {
            self.healthy.lock().unwrap().insert(port, false);
        }
        if self.shutdown_stops_processes.load(Ordering::SeqCst) {
            for process in self.processes.lock().unwrap().iter() {
                process.lock().unwrap().exit = Some(ProcessExit { code: Some(0) });
            }
        }
        Ok(())
    }

    fn port_switch_drain(
        &self,
        base_url: &str,
        token: &um_desktop::gateway::ControlToken,
        lease: &str,
        action: DrainAction,
    ) -> Result<usize, String> {
        assert_eq!(lease.len(), 32);
        self.drain_calls.lock().unwrap().push(action);
        if *self.lose_drain_reply.lock().unwrap() == Some(action) {
            *self.unconfirmed_port.lock().unwrap() = Some(Self::port_of(base_url));
            return Err("fixture: lost reply".into());
        }
        match action {
            DrainAction::Wait => match self.drain_error.lock().unwrap().as_ref() {
                Some(reason) => Err(reason.clone()),
                None => Ok(self.drain_counts.lock().unwrap().pop_front().unwrap_or(0)),
            },
            DrainAction::Commit => self.shutdown(base_url, token).map(|()| 0),
            DrainAction::Cancel => Ok(0),
        }
    }

    fn listener_down(&self, base_url: &str) -> bool {
        let remaining = self.listener_down_after.load(Ordering::SeqCst);
        if remaining != usize::MAX {
            if remaining <= 1 {
                self.listener_down_after.store(usize::MAX, Ordering::SeqCst);
                self.healthy
                    .lock()
                    .unwrap()
                    .insert(Self::port_of(base_url), false);
            } else {
                self.listener_down_after
                    .store(remaining - 1, Ordering::SeqCst);
            }
        }
        self.health(base_url).is_err()
    }
}

#[derive(Default)]
struct NoSleep {
    sleeps: Mutex<Vec<Duration>>,
}

impl NoSleep {
    fn total(&self) -> Duration {
        self.sleeps.lock().unwrap().iter().sum()
    }
}

impl Sleeper for NoSleep {
    fn sleep(&self, duration: Duration) {
        self.sleeps.lock().unwrap().push(duration);
    }
}

struct SharedSleeper(Arc<NoSleep>);

impl Sleeper for SharedSleeper {
    fn sleep(&self, duration: Duration) {
        self.0.sleep(duration);
    }
}

struct SharedLauncher(Arc<FakeLauncher>);

impl ProcessLauncher for SharedLauncher {
    fn spawn(
        &self,
        program: &GatewayProgram,
        args: &[OsString],
        envs: &[(OsString, OsString)],
        stderr_log: &Path,
    ) -> Result<Box<dyn ChildProcess>, String> {
        self.0.spawn_inner(program, args, envs, stderr_log)
    }
}

/// The fake processes do not listen, so the loopback port checks are the only
/// shared resource. Serialize the supervisor tests that use 7997.
static PORT_LOCK: Mutex<()> = Mutex::new(());

struct FakeWorld {
    _port_guard: std::sync::MutexGuard<'static, ()>,
    launcher: Arc<FakeLauncher>,
    http: Arc<FakeHttp>,
    sleeper: Arc<NoSleep>,
}

impl FakeWorld {
    fn new() -> Self {
        let port_guard = PORT_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let processes = Arc::new(Mutex::new(Vec::new()));
        let http = Arc::new(FakeHttp::new(Arc::clone(&processes)));
        let launcher = Arc::new(FakeLauncher {
            processes: Arc::clone(&processes),
            ..Default::default()
        });
        launcher.attach_http(Arc::clone(&http));
        Self {
            _port_guard: port_guard,
            launcher,
            http,
            sleeper: Arc::new(NoSleep::default()),
        }
    }

    fn supervisor(&self, dir: &TempDir, port: u16) -> GatewaySupervisor {
        self.supervisor_with_program(dir, port, Ok(GatewayProgram::plain("fake-gateway.exe")))
    }

    fn supervisor_with_program(
        &self,
        dir: &TempDir,
        port: u16,
        program: Result<GatewayProgram, BinaryError>,
    ) -> GatewaySupervisor {
        GatewaySupervisor::new(
            port,
            InstancePaths::under(dir.path()),
            program,
            Arc::clone(&self.http) as Arc<dyn GatewayHttp>,
            Box::new(SharedLauncher(Arc::clone(&self.launcher))),
            Box::new(SharedSleeper(Arc::clone(&self.sleeper))),
        )
    }
}

#[test]
fn start_waits_for_health_and_reports_a_managed_child() {
    let dir = TempDir::new("gateway-start");
    let world = FakeWorld::new();
    // Require a second post-spawn probe, even with no pre-existing token.
    world.http.pending_health.store(true, Ordering::SeqCst);
    let mut supervisor = world.supervisor(&dir, 7997);
    let status = supervisor.start_or_attach();
    assert_eq!(
        status.state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert_eq!(status.port, 7997);
    assert_eq!(status.base_url, "http://127.0.0.1:7997");
    assert_eq!(supervisor.child_count(), 1);
    assert_eq!(world.launcher.spawn_count(), 1);
    assert!(
        world.http.health_calls() >= 2,
        "the start must wait for /health"
    );

    let record = world.launcher.record(0);
    assert_eq!(record.program, PathBuf::from("fake-gateway.exe"));
    assert!(record.prefix_args.is_empty());
    assert!(record
        .args
        .windows(2)
        .any(|pair| pair == ["--port", "7997"]));
    assert!(record
        .args
        .windows(2)
        .any(|pair| pair == ["--mode", "production"]));
    assert!(record
        .args
        .windows(2)
        .any(|pair| pair == ["--role", "local"]));
    assert!(record
        .envs
        .iter()
        .any(|(key, _)| key == "CHAT2API_LOGIN_HISTORY_FILE"));

    let token_file = dir.path().join("instance").join("admin-control-token");
    let token = std::fs::read_to_string(&token_file).expect("token file");
    assert_eq!(token.trim().len(), 64);
    assert!(!record.args.iter().any(|arg| arg.contains(token.trim())));
    assert!(!record
        .envs
        .iter()
        .any(|(_, value)| value.contains(token.trim())));

    let log = std::fs::read_to_string(&status.supervision_log).expect("supervision log");
    assert!(log.contains("\"event\":\"start\""));
    assert!(!log.contains(token.trim()));
}

fn seed_instance_token(dir: &TempDir) {
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().expect("instance paths");
    ensure_control_token(&paths.control_token).expect("test instance token");
}

#[test]
fn identity_missing_or_invalid_token_never_attaches_to_a_healthy_listener() {
    for invalid in [false, true] {
        let dir = TempDir::new("identity-missing");
        let paths = InstancePaths::under(dir.path());
        paths.ensure_dirs().unwrap();
        if invalid {
            std::fs::write(&paths.control_token, b"invalid").unwrap();
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let world = FakeWorld::new();
        world.http.healthy_instance(port);
        let mut supervisor = world.supervisor(&dir, port);
        assert!(matches!(
            supervisor.start_or_attach().state,
            GatewayState::PortInUse { .. }
        ));
        assert_eq!(world.launcher.spawn_count(), 0);
        assert_eq!(paths.control_token.exists(), invalid);
        if invalid {
            assert_eq!(std::fs::read(paths.control_token).unwrap(), b"invalid");
        }
        assert!(world.http.shutdown_calls().is_empty());
    }
}

#[test]
fn identity_plain_health_is_not_an_instance_proof() {
    let dir = TempDir::new("identity-probe");
    seed_instance_token(&dir);
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let world = FakeWorld::new();
    world.http.healthy_instance(port);
    world.http.unconfirmed.store(true, Ordering::SeqCst);
    let mut supervisor = world.supervisor(&dir, port);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::PortInUse { .. }
    ));
    assert_eq!(world.launcher.spawn_count(), 0);
    assert!(world.http.shutdown_calls().is_empty());
}

#[test]
fn identity_managed_waits_for_proof_and_only_reaps_its_own_child() {
    let dir = TempDir::new("identity-managed");
    let world = FakeWorld::new();
    world.http.unconfirmed.store(true, Ordering::SeqCst);
    let mut supervisor = world.supervisor(&dir, 7997);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::HealthTimeout { .. }
    ));
    assert_eq!(supervisor.child_count(), 1);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::HealthTimeout { .. }
    ));
    world.http.unconfirmed.store(false, Ordering::SeqCst);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    ));
    world.http.unconfirmed.store(true, Ordering::SeqCst);
    assert_eq!(
        supervisor.stop(StopReason::UserRequested).state,
        GatewayState::Stopped
    );
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(supervisor.child_count(), 0);
    assert!(world.http.shutdown_calls().is_empty());
    assert!(world.http.drain_calls.lock().unwrap().is_empty());
}

#[test]
fn identity_attached_rechecks_and_recovers_without_spawning() {
    let dir = TempDir::new("identity-monitor");
    seed_instance_token(&dir);
    let world = FakeWorld::new();
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    let attached = GatewayState::Running {
        ownership: Ownership::Attached,
    };
    assert_eq!(supervisor.start_or_attach().state, attached);
    assert!(supervisor.monitor_exit(true).is_none());
    world.http.unconfirmed.store(true, Ordering::SeqCst);
    let lost = supervisor.monitor_exit(true).expect("attachment lost");
    assert!(matches!(lost.state, GatewayState::HealthTimeout { .. }));
    assert!(supervisor.monitor_exit(false).is_none());
    world.http.unconfirmed.store(false, Ordering::SeqCst);
    assert_eq!(
        supervisor
            .monitor_exit(false)
            .expect("proof restored")
            .state,
        attached
    );
    assert!(supervisor.monitor_exit(true).is_none());
    assert_eq!(world.launcher.spawn_count(), 0);
    assert!(world.http.shutdown_calls().is_empty());
}

#[test]
fn identity_changed_before_stop_or_drain_prevents_control_and_save() {
    for action in ["stop", "switch", "switch-after-monitor"] {
        let dir = TempDir::new("identity-operations");
        seed_instance_token(&dir);
        let world = FakeWorld::new();
        world.http.healthy_instance(7997);
        let mut supervisor = world.supervisor(&dir, 7997);
        assert!(matches!(
            supervisor.start_or_attach().state,
            GatewayState::Running {
                ownership: Ownership::Attached
            }
        ));
        world.http.unconfirmed.store(true, Ordering::SeqCst);
        if action == "stop" {
            assert!(matches!(
                supervisor.stop(StopReason::UserRequested).state,
                GatewayState::HealthTimeout { .. }
            ));
        } else {
            if action == "switch-after-monitor" {
                supervisor.monitor_exit(true);
            }
            let mut saved = Vec::new();
            let outcome = supervisor.switch_port(7996, &mut |port| {
                saved.push(port);
                Ok(())
            });
            assert!(
                matches!(outcome, PortSwitch::Rejected { .. }),
                "{outcome:?}"
            );
            assert_eq!(supervisor.port(), 7997);
            assert!(saved.is_empty());
        }
        assert_eq!(world.sleeper.total(), Duration::ZERO);
        assert_eq!(world.launcher.spawn_count(), 0);
        assert!(world.http.shutdown_calls().is_empty());
        assert!(world.http.drain_calls.lock().unwrap().is_empty());
    }
}

#[test]
fn start_attaches_to_a_healthy_instance_without_spawning() {
    let dir = TempDir::new("gateway-attach");
    let world = FakeWorld::new();
    seed_instance_token(&dir);
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    let status = supervisor.start_or_attach();
    assert_eq!(
        status.state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    );
    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(world.launcher.spawn_count(), 0);
    let log = std::fs::read_to_string(&status.supervision_log).expect("supervision log");
    assert!(log.contains("\"event\":\"attach\""));
}

#[test]
fn a_second_start_reuses_the_single_managed_child() {
    let dir = TempDir::new("gateway-single");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let _ = supervisor.start_or_attach();
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(supervisor.child_count(), 1);
}

#[test]
fn a_restart_after_the_managed_child_exited_does_not_claim_it() {
    let dir = TempDir::new("gateway-child-exited");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    world.launcher.process(0).lock().unwrap().exit = Some(ProcessExit { code: Some(0) });
    let status = supervisor.start_or_attach();
    assert_eq!(
        status.state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    );
    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn an_occupied_port_is_a_distinct_state_and_spawns_nothing() {
    let dir = TempDir::new("gateway-port-in-use");
    let world = FakeWorld::new();
    let (port, listener) = occupied_port();
    let mut supervisor = world.supervisor(&dir, port);
    let status = supervisor.start_or_attach();
    match status.state {
        GatewayState::PortInUse {
            port: reported,
            reason,
        } => {
            assert_eq!(reported, port);
            assert!(reason.contains(&port.to_string()), "{reason}");
        }
        other => panic!("an occupied port must be distinct, got {other:?}"),
    }
    assert_eq!(world.launcher.spawn_count(), 0);
    drop(listener);
}

#[test]
fn a_start_failure_reports_the_exit_and_the_stderr_tail() {
    let dir = TempDir::new("gateway-start-failed");
    let world = FakeWorld::new();
    world.http.fail_port(7997);
    world.launcher.fail_spawn_on(7997, 1);
    let mut supervisor = world.supervisor(&dir, 7997);
    let status = supervisor.start_or_attach();
    match &status.state {
        GatewayState::StartFailed { reason, kind } => {
            assert_eq!(*kind, GatewayStartFailure::Exited { code: Some(1) });
            assert!(reason.contains("退出码 1"), "{reason}");
            assert!(reason.contains("fake gateway stderr"), "{reason}");
        }
        other => panic!("a failed start must be distinct, got {other:?}"),
    }
    assert_eq!(supervisor.child_count(), 0);
    assert!(status.card().detail.contains("退出码 1"));
    assert!(!status.card().detail.contains("fake gateway stderr"));
    let log = std::fs::read_to_string(&status.supervision_log).expect("supervision log");
    assert!(log.contains("\"event\":\"start_failed\""));
}

#[test]
fn a_health_timeout_keeps_the_child_and_reports_the_log() {
    let dir = TempDir::new("gateway-health-timeout");
    let world = FakeWorld::new();
    world.http.fail_port(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    let status = supervisor.start_or_attach();
    match status.state {
        GatewayState::HealthTimeout { reason } => {
            assert!(reason.contains("20 秒"), "{reason}");
            assert!(reason.contains("127.0.0.1:7997"), "{reason}");
        }
        other => panic!("a health timeout must be distinct, got {other:?}"),
    }
    assert_eq!(supervisor.child_count(), 1);
    assert_eq!(world.sleeper.total(), Duration::from_secs(20));
}

#[test]
fn a_missing_binary_is_a_setup_failure_with_the_reason() {
    let dir = TempDir::new("gateway-setup-failed");
    let world = FakeWorld::new();
    let program = Err(BinaryError::NotFound {
        tried: vec![PathBuf::from(r"C:\missing\um-gateway.exe")],
    });
    let mut supervisor = world.supervisor_with_program(&dir, 7997, program);
    let status = supervisor.start_or_attach();
    match status.state {
        GatewayState::SetupFailed {
            reason,
            kind: GatewaySetupFailure::MissingBinary,
        } => {
            assert!(reason.contains("未找到网关二进制"), "{reason}");
        }
        other => panic!("a missing binary must be a setup failure, got {other:?}"),
    }
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn a_non_executable_binary_is_not_reported_as_missing() {
    let dir = TempDir::new("gateway-binary-not-executable");
    let world = FakeWorld::new();
    let program = Err(BinaryError::NotExecutable {
        path: PathBuf::from(r"C:\Users\alice\AppData\Local\Chat2API\um-gateway.exe"),
        reason: "fixture denied".to_string(),
    });
    let mut supervisor = world.supervisor_with_program(&dir, 7997, program);

    let status = supervisor.start_or_attach();
    assert_eq!(
        status.state,
        GatewayState::SetupFailed {
            reason: r"网关二进制不可执行：C:\Users\alice\AppData\Local\Chat2API\um-gateway.exe（fixture denied）"
                .to_string(),
            kind: GatewaySetupFailure::BinaryNotExecutable,
        }
    );
    assert_eq!(status.card().value, "网关程序不可用");
    assert!(!status.card().detail.contains("缺少"));
    assert!(!status.card().detail.contains("alice"));
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn a_profile_file_is_reported_from_metadata_without_exposing_its_path() {
    let dir = TempDir::new("gateway-profile-file");
    let paths = InstancePaths::under(dir.path());
    std::fs::create_dir_all(&paths.instance_dir).expect("create instance directory");
    std::fs::write(&paths.profile_dir, b"occupied").expect("occupy profile path");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);

    let status = supervisor.start_or_attach();
    assert_eq!(
        status.state,
        GatewayState::SetupFailed {
            reason: "网关资料目录被同名文件占用".to_string(),
            kind: GatewaySetupFailure::ProfilePathOccupied,
        }
    );
    let root = dir.path().to_string_lossy().into_owned();
    assert!(!status.card().detail.contains(&root));
    let log = std::fs::read_to_string(&status.supervision_log).expect("supervision log");
    assert!(!log.contains(&root), "{log}");
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn a_control_path_directory_is_reported_from_metadata_without_exposing_its_path() {
    let dir = TempDir::new("gateway-control-directory");
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().expect("instance directories");
    std::fs::create_dir_all(&paths.control_token).expect("occupy control path");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);

    let status = supervisor.start_or_attach();
    assert_eq!(
        status.state,
        GatewayState::SetupFailed {
            reason: "控制文件路径被同名目录占用".to_string(),
            kind: GatewaySetupFailure::ControlPathOccupied,
        }
    );
    let root = dir.path().to_string_lossy().into_owned();
    assert!(!status.card().detail.contains(&root));
    let log = std::fs::read_to_string(&status.supervision_log).expect("supervision log");
    assert!(!log.contains(&root), "{log}");
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn an_instance_path_file_is_reported_as_the_failed_directory() {
    let dir = TempDir::new("gateway-instance-directory-file");
    let paths = InstancePaths::under(dir.path());
    std::fs::write(&paths.instance_dir, b"occupied").expect("occupy instance path");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);

    let status = supervisor.start_or_attach();
    match &status.state {
        GatewayState::SetupFailed { reason, kind } => {
            assert_eq!(*kind, GatewaySetupFailure::InstanceDirectoryUnavailable);
            assert!(reason.contains("创建实例目录失败"), "{reason}");
        }
        other => panic!("expected an instance directory failure, got {other:?}"),
    }
    let root = dir.path().to_string_lossy().into_owned();
    assert!(!status.card().detail.contains(&root));
    assert!(status.card().detail.contains("实例目录"));
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn an_empty_control_token_keeps_its_error_but_the_card_hides_the_path() {
    let dir = TempDir::new("gateway-empty-control-token");
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().expect("instance directories");
    std::fs::write(&paths.control_token, b"").expect("empty control token");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);

    let status = supervisor.start_or_attach();
    match &status.state {
        GatewayState::SetupFailed { reason, kind } => {
            assert_eq!(*kind, GatewaySetupFailure::ControlTokenUnavailable);
            assert!(reason.contains("控制令牌为空"), "{reason}");
        }
        other => panic!("an empty control token must stay a setup failure, got {other:?}"),
    }
    let root = dir.path().to_string_lossy().into_owned();
    assert!(!status.card().detail.contains(&root));
    assert!(status.card().detail.contains("控制凭据"));
    assert!(!status.card().detail.contains("删除"));
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn a_log_directory_file_has_its_own_safe_setup_failure() {
    let dir = TempDir::new("gateway-log-directory-file");
    let paths = InstancePaths::under(dir.path());
    std::fs::create_dir_all(&paths.instance_dir).expect("instance directory");
    std::fs::create_dir_all(&paths.profile_dir).expect("profile directory");
    std::fs::write(
        paths.supervision_log.parent().expect("log parent"),
        b"occupied",
    )
    .expect("occupy log directory");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);

    let status = supervisor.start_or_attach();
    match &status.state {
        GatewayState::SetupFailed { kind, .. } => {
            assert_eq!(
                *kind,
                GatewaySetupFailure::SupervisionLogDirectoryUnavailable
            );
        }
        other => panic!("expected a log directory failure, got {other:?}"),
    }
    let root = dir.path().to_string_lossy().into_owned();
    assert!(!status.card().detail.contains(&root));
    assert!(status.card().detail.contains("日志目录"));
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn stop_posts_shutdown_and_waits_for_its_own_child() {
    let dir = TempDir::new("gateway-stop");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let status = supervisor.stop(StopReason::UserRequested);
    assert_eq!(status.state, GatewayState::Stopped);
    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(world.http.shutdown_calls(), vec![7997]);
    let process = world.launcher.process(0);
    let process = process.lock().unwrap();
    assert!(!process.killed, "a graceful stop must not kill the child");
    drop(process);
    let log = std::fs::read_to_string(&status.supervision_log).expect("supervision log");
    assert!(log.contains("\"event\":\"stop\""), "{log}");
    assert!(log.contains("\"reason\":\"user\""), "{log}");
    assert!(!log.contains("\"forced\":true"), "{log}");
}

#[test]
fn stop_kills_its_own_child_only_after_the_timeout() {
    let dir = TempDir::new("gateway-stop-timeout");
    let world = FakeWorld::new();
    world.http.keep_process_after_shutdown();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let status = supervisor.stop(StopReason::UserRequested);
    assert_eq!(status.state, GatewayState::Stopped);
    assert_eq!(supervisor.child_count(), 0);
    let process = world.launcher.process(0);
    let process = process.lock().unwrap();
    assert!(process.killed, "only the timeout may kill the child");
    drop(process);
    assert!(world.sleeper.total() >= Duration::from_secs(10));
    let log = std::fs::read_to_string(&status.supervision_log).expect("supervision log");
    assert!(log.contains("\"forced\":true"), "{log}");
}

#[test]
fn stop_never_kills_an_attached_instance() {
    let dir = TempDir::new("gateway-stop-attached");
    let world = FakeWorld::new();
    seed_instance_token(&dir);
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let status = supervisor.stop(StopReason::UserRequested);
    assert_eq!(status.state, GatewayState::Stopped);
    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(world.http.shutdown_calls(), vec![7997]);
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn stop_keeps_an_attached_instance_that_does_not_stop() {
    let dir = TempDir::new("gateway-stop-attached-timeout");
    let world = FakeWorld::new();
    seed_instance_token(&dir);
    world.http.healthy_instance(7997);
    world.http.keep_healthy_after_shutdown();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let status = supervisor.stop(StopReason::UserRequested);
    match status.state {
        GatewayState::StopFailed { reason } => {
            assert!(reason.contains("10 秒"), "{reason}");
        }
        other => panic!("an attached instance that does not stop must fail, got {other:?}"),
    }
    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(world.http.shutdown_calls(), vec![7997]);
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn switch_port_stops_the_old_and_starts_the_new_port() {
    let dir = TempDir::new("gateway-switch");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7996, &mut |port| {
        saved.push(port);
        Ok(())
    });
    assert_eq!(
        outcome,
        PortSwitch::Switched {
            from: 7997,
            to: 7996
        }
    );
    assert_eq!(supervisor.port(), 7996);
    assert_eq!(saved, vec![7996]);
    assert_eq!(world.launcher.spawn_count(), 2);
    assert_eq!(world.http.shutdown_calls(), vec![7997]);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert!(
        world.http.health("http://127.0.0.1:7996").is_ok(),
        "the new port must be healthy after the switch"
    );
    assert!(
        world.http.health("http://127.0.0.1:7997").is_err(),
        "the old port must stop after the switch"
    );
}

fn loses_proof_while_draining(switching: bool, quit: bool) {
    let dir = TempDir::new("recheck-drain-owner");
    seed_instance_token(&dir);
    let world = FakeWorld::new();
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    ));
    *world.http.drain_counts.lock().unwrap() = if switching { [0].into() } else { [1, 0].into() };
    let quitting = AtomicBool::new(false);
    let mut saved = vec![];
    let outcome = supervisor.switch_port_with_progress(
        7996,
        &mut |port| {
            saved.push(port);
            Ok(())
        },
        &mut |step| {
            if matches!(step, PortSwitchProgress::Switching) == switching {
                world.http.unconfirmed.store(true, Ordering::SeqCst);
                quitting.store(quit, Ordering::SeqCst);
            }
        },
        &|| quitting.load(Ordering::SeqCst),
    );
    assert_eq!(*world.http.drain_calls.lock().unwrap(), [DrainAction::Wait]);
    match outcome {
        PortSwitch::Unconfirmed { reason, .. } => {
            assert!(reason.contains("排空状态未确认"), "{reason}");
        }
        other => panic!("an unconfirmed drain lease must be reported, got {other:?}"),
    }
    if quit {
        assert_eq!(world.sleeper.total(), Duration::from_millis(250));
    } else {
        assert_eq!(world.sleeper.total(), Duration::from_secs(8));
    }
    assert!(matches!(
        supervisor.status().state,
        GatewayState::HealthTimeout { .. }
    ));
    assert!(saved.is_empty());
    assert_eq!(supervisor.port(), 7997);
    assert!(world.http.shutdown_calls().is_empty());
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn recheck_drain_before_wait() {
    loses_proof_while_draining(false, false);
}

#[test]
fn recheck_drain_before_commit() {
    loses_proof_while_draining(true, false);
}

#[test]
fn recheck_drain_before_cancel() {
    loses_proof_while_draining(false, true);
}

#[test]
fn recheck_drain_quit_while_switching_cancels_instead_of_committing() {
    let dir = TempDir::new("quit-before-commit");
    seed_instance_token(&dir);
    let world = FakeWorld::new();
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.start_or_attach();
    let quitting = AtomicBool::new(false);
    let outcome = supervisor.switch_port_with_progress(
        7996,
        &mut |_| panic!("a cancelled switch must not be saved"),
        &mut |step| {
            if step == PortSwitchProgress::Switching {
                quitting.store(true, Ordering::SeqCst);
            }
        },
        &|| quitting.load(Ordering::SeqCst),
    );
    assert_eq!(
        *world.http.drain_calls.lock().unwrap(),
        [DrainAction::Wait, DrainAction::Cancel]
    );
    assert!(matches!(outcome, PortSwitch::Rejected { .. }));
    assert_eq!(supervisor.port(), 7997);
    assert!(world.http.shutdown_calls().is_empty());
}

#[test]
fn recheck_drain_does_not_cancel_against_a_replacement_after_a_lost_reply() {
    let dir = TempDir::new("recheck-lost-reply");
    seed_instance_token(&dir);
    let world = FakeWorld::new();
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.start_or_attach();
    *world.http.lose_drain_reply.lock().unwrap() = Some(DrainAction::Wait);
    let outcome = supervisor.switch_port(7996, &mut |_| panic!("unexpected save"));
    assert_eq!(*world.http.drain_calls.lock().unwrap(), [DrainAction::Wait]);
    assert!(matches!(outcome, PortSwitch::Rejected { .. }));
    assert_eq!(supervisor.port(), 7997);
    assert!(world.http.shutdown_calls().is_empty());
    assert_eq!(world.launcher.spawn_count(), 0);
    assert_eq!(world.sleeper.total(), Duration::ZERO);
    assert!(matches!(
        supervisor.status().state,
        GatewayState::HealthTimeout { .. }
    ));
}

#[test]
fn lost_commit_reply_waits_for_attached_listener_and_continues_switch() {
    let dir = TempDir::new("lost-commit-listener-stop");
    seed_instance_token(&dir);
    let world = FakeWorld::new();
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    ));
    *world.http.drain_counts.lock().unwrap() = [0].into();
    *world.http.lose_drain_reply.lock().unwrap() = Some(DrainAction::Commit);
    world.http.stop_listener_after(3);

    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7996, &mut |port| {
        saved.push(port);
        Ok(())
    });

    assert_eq!(
        outcome,
        PortSwitch::Switched {
            from: 7997,
            to: 7996
        }
    );
    assert_eq!(
        *world.http.drain_calls.lock().unwrap(),
        [DrainAction::Wait, DrainAction::Commit]
    );
    assert!(world.http.shutdown_calls().is_empty());
    assert_eq!(saved, [7996]);
    assert_eq!(world.sleeper.total(), Duration::from_millis(100));
    assert_eq!(supervisor.port(), 7996);
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert!(world.http.health("http://127.0.0.1:7997").is_err());
    assert!(world.http.health("http://127.0.0.1:7996").is_ok());
}

#[test]
fn lost_commit_reply_reports_unconfirmed_stop_without_cancelling() {
    let dir = TempDir::new("lost-commit-stop-unconfirmed");
    seed_instance_token(&dir);
    let world = FakeWorld::new();
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.start_or_attach();
    *world.http.drain_counts.lock().unwrap() = [0].into();
    *world.http.lose_drain_reply.lock().unwrap() = Some(DrainAction::Commit);

    let outcome = supervisor.switch_port(7996, &mut |_| panic!("unexpected save"));
    match outcome {
        PortSwitch::Unconfirmed { reason, .. } => {
            assert!(reason.contains("停止未确认"), "{reason}");
        }
        other => panic!("a lost commit reply must report an unconfirmed stop, got {other:?}"),
    }
    assert_eq!(
        *world.http.drain_calls.lock().unwrap(),
        [DrainAction::Wait, DrainAction::Commit]
    );
    assert!(world.http.shutdown_calls().is_empty());
    assert_eq!(world.sleeper.total(), Duration::from_secs(10));
    assert_eq!(supervisor.port(), 7997);
    assert_eq!(world.launcher.spawn_count(), 0);
    assert!(matches!(
        supervisor.status().state,
        GatewayState::StopFailed { .. }
    ));
}

#[test]
fn drain_lease_retries_owner_probe_and_cancels_after_transient_failure() {
    let dir = TempDir::new("drain-owner-retry");
    seed_instance_token(&dir);
    let world = FakeWorld::new();
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.start_or_attach();
    *world.http.drain_counts.lock().unwrap() = [1].into();
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port_with_progress(
        7996,
        &mut |port| {
            saved.push(port);
            Ok(())
        },
        &mut |step| {
            if step == (PortSwitchProgress::Waiting { in_flight: 1 }) {
                world.http.pending_health_checks.store(2, Ordering::SeqCst);
                world.http.fail_drain("fixture: wait failed");
            }
        },
        &|| false,
    );

    match outcome {
        PortSwitch::Rejected { reason, .. } => {
            assert!(reason.contains("旧端口未通过本机网关校验"), "{reason}");
        }
        other => panic!("a cancelled drain lease must be released, got {other:?}"),
    }
    assert_eq!(
        *world.http.drain_calls.lock().unwrap(),
        [DrainAction::Wait, DrainAction::Cancel]
    );
    assert_eq!(world.sleeper.total(), Duration::from_millis(500));
    assert!(saved.is_empty());
    assert_eq!(supervisor.port(), 7997);
    assert_eq!(world.launcher.spawn_count(), 0);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    );
}

#[test]
fn drain_lease_owner_retry_stops_at_the_eight_second_ttl() {
    let dir = TempDir::new("drain-owner-ttl");
    seed_instance_token(&dir);
    let world = FakeWorld::new();
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.start_or_attach();
    *world.http.drain_counts.lock().unwrap() = [1].into();
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port_with_progress(
        7996,
        &mut |port| {
            saved.push(port);
            Ok(())
        },
        &mut |step| {
            if step == (PortSwitchProgress::Waiting { in_flight: 1 }) {
                world.http.unconfirmed.store(true, Ordering::SeqCst);
            }
        },
        &|| false,
    );

    match outcome {
        PortSwitch::Unconfirmed { reason, .. } => {
            assert!(reason.contains("排空状态未确认"), "{reason}");
            assert!(reason.contains("8 秒"), "{reason}");
        }
        other => panic!("an unconfirmed drain lease must be reported, got {other:?}"),
    }
    assert_eq!(*world.http.drain_calls.lock().unwrap(), [DrainAction::Wait]);
    assert_eq!(world.sleeper.total(), Duration::from_secs(8));
    assert!(saved.is_empty());
    assert_eq!(supervisor.port(), 7997);
    assert_eq!(world.launcher.spawn_count(), 0);
    assert!(matches!(
        supervisor.status().state,
        GatewayState::HealthTimeout { .. }
    ));
}

#[test]
fn drain_lease_retry_stops_when_cancelled_during_retry_sleep() {
    let dir = TempDir::new("drain-owner-cancel");
    seed_instance_token(&dir);
    let world = FakeWorld::new();
    world.http.healthy_instance(7997);
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.start_or_attach();
    *world.http.drain_counts.lock().unwrap() = [1].into();
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port_with_progress(
        7996,
        &mut |port| {
            saved.push(port);
            Ok(())
        },
        &mut |step| {
            if step == (PortSwitchProgress::Waiting { in_flight: 1 }) {
                world.http.unconfirmed.store(true, Ordering::SeqCst);
            }
        },
        &|| world.sleeper.total() >= Duration::from_millis(500),
    );

    match outcome {
        PortSwitch::Unconfirmed { reason, .. } => {
            assert!(reason.contains("排空状态未确认"), "{reason}");
        }
        other => panic!("a cancelled drain retry must be reported, got {other:?}"),
    }
    assert_eq!(*world.http.drain_calls.lock().unwrap(), [DrainAction::Wait]);
    assert_eq!(world.sleeper.total(), Duration::from_millis(500));
    assert!(saved.is_empty());
    assert_eq!(supervisor.port(), 7997);
    assert_eq!(world.launcher.spawn_count(), 0);
    assert!(matches!(
        supervisor.status().state,
        GatewayState::HealthTimeout { .. }
    ));
}

#[test]
fn managed_child_exit_during_health_probe_does_not_send_management_header() {
    let dir = TempDir::new("managed-child-replaced");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    ));
    let child = world.launcher.process(0);
    world.http.after_next_health(move || {
        child.lock().unwrap().exit = Some(ProcessExit { code: Some(0) });
    });
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7996, &mut |port| {
        saved.push(port);
        Ok(())
    });

    assert_eq!(
        outcome,
        PortSwitch::Switched {
            from: 7997,
            to: 7996
        }
    );
    assert!(world.http.drain_calls.lock().unwrap().is_empty());
    assert!(world.http.shutdown_calls().is_empty());
    assert!(world.http.health("http://127.0.0.1:7997").is_ok());
    assert_eq!(saved, [7996]);
    assert_eq!(supervisor.port(), 7996);
    assert_eq!(world.launcher.spawn_count(), 2);
    assert_eq!(world.sleeper.total(), Duration::ZERO);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
}

#[test]
fn managed_child_pid_change_during_health_probe_does_not_send_management_header() {
    let dir = TempDir::new("managed-child-pid-change");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.start_or_attach();
    let child = world.launcher.process(0);
    world.http.after_next_health(move || {
        child.lock().unwrap().pid = 4243;
    });
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7996, &mut |port| {
        saved.push(port);
        Ok(())
    });

    match outcome {
        PortSwitch::Unconfirmed { reason, .. } => {
            assert!(reason.contains("排空状态未确认"), "{reason}");
        }
        other => panic!("a changed managed child must keep the drain unconfirmed, got {other:?}"),
    }
    assert!(world.http.drain_calls.lock().unwrap().is_empty());
    assert!(saved.is_empty());
    assert_eq!(supervisor.port(), 7997);
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(world.sleeper.total(), Duration::ZERO);
}

#[test]
fn managed_child_state_error_during_health_probe_does_not_send_management_header() {
    let dir = TempDir::new("managed-child-wait-error");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.start_or_attach();
    let child = world.launcher.process(0);
    world.http.after_next_health(move || {
        child.lock().unwrap().try_wait_error = Some("fixture: process state unavailable".into());
    });
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7996, &mut |port| {
        saved.push(port);
        Ok(())
    });

    match outcome {
        PortSwitch::Unconfirmed { reason, .. } => {
            assert!(reason.contains("排空状态未确认"), "{reason}");
        }
        other => {
            panic!("an unreadable managed child must keep the drain unconfirmed, got {other:?}")
        }
    }
    assert!(world.http.drain_calls.lock().unwrap().is_empty());
    assert!(saved.is_empty());
    assert_eq!(supervisor.port(), 7997);
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(world.sleeper.total(), Duration::ZERO);
}

#[test]
fn switch_port_waits_for_zero_and_quit_cancels_without_saving() {
    let dir = TempDir::new("gateway-switch-drain");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let mut saved = Vec::new();
    let mut stages = Vec::new();
    let quitting = AtomicBool::new(false);
    *world.http.drain_counts.lock().unwrap() = [2, 1, 0].into();
    let cancelled = supervisor.switch_port_with_progress(
        7996,
        &mut |port| {
            saved.push(port);
            Ok(())
        },
        &mut |stage| {
            stages.push(stage);
            if stage == (PortSwitchProgress::Waiting { in_flight: 1 }) {
                quitting.store(true, Ordering::SeqCst);
            }
        },
        &|| quitting.load(Ordering::SeqCst),
    );
    assert!(matches!(cancelled, PortSwitch::Rejected { .. }));
    assert!(saved.is_empty());
    assert!(world.http.shutdown_calls().is_empty());
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(
        *world.http.drain_calls.lock().unwrap(),
        [DrainAction::Wait, DrainAction::Wait, DrainAction::Cancel]
    );
    assert_eq!(
        stages,
        [
            PortSwitchProgress::Waiting { in_flight: 2 },
            PortSwitchProgress::Waiting { in_flight: 1 },
        ]
    );

    *world.http.drain_counts.lock().unwrap() = [1, 0].into();
    world.http.drain_calls.lock().unwrap().clear();
    stages.clear();
    let completed = supervisor.switch_port_with_progress(
        7996,
        &mut |port| {
            assert_eq!(
                *world.http.drain_calls.lock().unwrap(),
                [DrainAction::Wait, DrainAction::Wait, DrainAction::Commit]
            );
            saved.push(port);
            Ok(())
        },
        &mut |stage| stages.push(stage),
        &|| false,
    );
    assert!(matches!(completed, PortSwitch::Switched { .. }));
    assert_eq!(saved, [7996]);
    assert_eq!(
        stages,
        [
            PortSwitchProgress::Waiting { in_flight: 1 },
            PortSwitchProgress::Switching,
        ]
    );
}

#[test]
fn quit_during_the_drain_cancels_the_switch_and_stops_the_old_instance() {
    let dir = TempDir::new("gateway-switch-quit");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let mut saved = Vec::new();
    let quitting = AtomicBool::new(false);
    *world.http.drain_counts.lock().unwrap() = [2, 1].into();
    let outcome = supervisor.switch_port_with_progress(
        7996,
        &mut |port| {
            saved.push(port);
            Ok(())
        },
        &mut |stage| {
            if stage == (PortSwitchProgress::Waiting { in_flight: 1 }) {
                quitting.store(true, Ordering::SeqCst);
            }
        },
        &|| quitting.load(Ordering::SeqCst),
    );
    assert!(matches!(outcome, PortSwitch::Rejected { .. }));
    assert!(
        saved.is_empty(),
        "a cancelled switch must not save the new port"
    );
    assert_eq!(world.launcher.spawn_count(), 1, "no new gateway may start");
    assert!(world.http.shutdown_calls().is_empty());

    let mut quit_called = false;
    let status = quit_app(&mut supervisor, &mut || quit_called = true);
    assert!(quit_called);
    assert_eq!(status.state, GatewayState::Stopped);
    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(world.http.shutdown_calls(), vec![7997]);
    assert_eq!(
        world.launcher.spawn_count(),
        1,
        "quit must stop the old instance instead of starting the new port"
    );
    assert!(saved.is_empty());
    let log = std::fs::read_to_string(&status.supervision_log).expect("supervision log");
    assert!(!log.contains("\"event\":\"switch\""), "{log}");
    assert!(!log.contains("\"event\":\"switch_restored\""), "{log}");
}

#[test]
fn switch_port_rejects_an_occupied_port_and_keeps_the_old_listener() {
    let dir = TempDir::new("gateway-switch-occupied");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let (new_port, listener) = occupied_port();
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(new_port, &mut |port| {
        saved.push(port);
        Ok(())
    });
    match outcome {
        PortSwitch::Rejected { from, to, reason } => {
            assert_eq!(from, 7997);
            assert_eq!(to, new_port);
            assert!(reason.contains(&new_port.to_string()), "{reason}");
        }
        other => panic!("an occupied port must be rejected, got {other:?}"),
    }
    assert_eq!(supervisor.port(), 7997);
    assert!(saved.is_empty());
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert!(
        world.http.health("http://127.0.0.1:7997").is_ok(),
        "the old listener must keep serving after a rejected switch"
    );
    assert_eq!(world.launcher.spawn_count(), 1);
    drop(listener);
}

#[test]
fn switch_port_restores_the_old_port_when_the_new_start_fails() {
    let dir = TempDir::new("gateway-switch-restore");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    world.http.fail_port(7996);
    world.launcher.fail_spawn_on(7996, 1);
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7996, &mut |port| {
        saved.push(port);
        Ok(())
    });
    match outcome {
        PortSwitch::Restored { from, to, reason } => {
            assert_eq!(from, 7997);
            assert_eq!(to, 7996);
            assert!(reason.contains("退出码 1"), "{reason}");
        }
        other => panic!("a failed new start must restore the old port, got {other:?}"),
    }
    assert_eq!(supervisor.port(), 7997);
    assert_eq!(saved, vec![7996, 7997]);
    assert_eq!(world.launcher.spawn_count(), 3);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert!(
        world.http.health("http://127.0.0.1:7997").is_ok(),
        "the restored old port must serve again"
    );
    assert!(
        world.http.health("http://127.0.0.1:7996").is_err(),
        "the failed new port must not stay healthy"
    );
}

#[test]
fn switch_port_restores_the_old_port_when_saving_the_new_port_fails() {
    let dir = TempDir::new("gateway-switch-save-failed");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7996, &mut |port| {
        saved.push(port);
        Err("磁盘已满".to_string())
    });
    match outcome {
        PortSwitch::Restored { from, to, reason } => {
            assert_eq!(from, 7997);
            assert_eq!(to, 7996);
            assert!(reason.contains("保存新端口失败"), "{reason}");
            assert!(reason.contains("磁盘已满"), "{reason}");
        }
        other => panic!("a failed save must restore the old port, got {other:?}"),
    }
    assert_eq!(supervisor.port(), 7997);
    assert_eq!(saved, vec![7996]);
    assert_eq!(world.launcher.spawn_count(), 2);
    assert!(
        world.http.health("http://127.0.0.1:7997").is_ok(),
        "the restored old port must serve again"
    );
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
}

#[test]
fn switch_port_restores_the_old_port_when_the_drain_fails() {
    let dir = TempDir::new("gateway-switch-drain-failed");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    // The old listener is already gone but the drain/stop wait reported failure.
    world.http.healthy.lock().unwrap().insert(7997, false);
    world
        .http
        .fail_drain("无法确认当前请求已经结束：网关没有响应");
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7996, &mut |port| {
        saved.push(port);
        Ok(())
    });
    match outcome {
        PortSwitch::Restored { from, to, reason } => {
            assert_eq!(from, 7997);
            assert_eq!(to, 7996);
            assert!(reason.contains("无法确认当前请求已经结束"), "{reason}");
        }
        other => panic!("a failed drain must restore the old port, got {other:?}"),
    }
    assert_eq!(supervisor.port(), 7997);
    assert!(saved.is_empty(), "the new port must not be saved");
    assert_eq!(world.launcher.spawn_count(), 2);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert!(
        world.http.health("http://127.0.0.1:7997").is_ok(),
        "the restored old port must serve again"
    );
    assert!(
        world.http.health("http://127.0.0.1:7996").is_err(),
        "the new port must not be started"
    );
}

#[test]
fn switch_port_does_not_replace_a_child_whose_exit_is_unconfirmed() {
    let dir = TempDir::new("gateway-switch-unconfirmed-exit");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    world.launcher.process(0).lock().unwrap().kill_fails = true;
    world.http.healthy.lock().unwrap().insert(7997, false);
    world.http.fail_drain("fixture: the listener closed");

    let outcome = supervisor.switch_port(7996, &mut |_| panic!("must not save the new port"));
    assert!(matches!(
        outcome,
        PortSwitch::RestoreFailed { ref restore_error, .. }
            if restore_error.contains("fixture: process cannot be stopped")
    ));
    assert!(matches!(
        supervisor.status().state,
        GatewayState::StopFailed { .. }
    ));
    assert_eq!(world.launcher.spawn_count(), 1);
    let child = world.launcher.process(0);
    child.lock().unwrap().kill_fails = false;
    assert_eq!(
        supervisor.stop(StopReason::UserRequested).state,
        GatewayState::Stopped
    );
    assert!(child.lock().unwrap().exit.is_some());
}

#[test]
fn restart_cancelled_after_stop_does_not_start_a_replacement() {
    let dir = TempDir::new("gateway-restart-cancelled");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let checks = AtomicUsize::new(0);
    let status = supervisor.restart_with_cancel(StopReason::UserRequested, &|| {
        checks.fetch_add(1, Ordering::SeqCst) > 0
    });
    assert_eq!(status.state, GatewayState::Stopped);
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn switch_port_rejects_governed_ports_without_touching_the_listener() {
    let dir = TempDir::new("gateway-switch-governed");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    for port in [8000, 8001, 8002, 8003] {
        let mut saved = Vec::new();
        let outcome = supervisor.switch_port(port, &mut |port| {
            saved.push(port);
            Ok(())
        });
        match outcome {
            PortSwitch::Rejected { from, to, reason } => {
                assert_eq!(from, 7997);
                assert_eq!(to, port);
                assert!(reason.contains(&port.to_string()), "{reason}");
            }
            other => panic!("governed port {port} must be rejected, got {other:?}"),
        }
        assert!(saved.is_empty());
    }
    assert_eq!(supervisor.port(), 7997);
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn switch_port_recovers_from_an_occupied_old_port() {
    let dir = TempDir::new("gateway-switch-recover-port");
    let world = FakeWorld::new();
    let (old_port, listener) = occupied_port();
    let mut supervisor = world.supervisor(&dir, old_port);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::PortInUse { .. }
    ));
    let new_port = free_port();
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(new_port, &mut |port| {
        saved.push(port);
        Ok(())
    });
    assert_eq!(
        outcome,
        PortSwitch::Switched {
            from: old_port,
            to: new_port
        }
    );
    assert_eq!(supervisor.port(), new_port);
    assert_eq!(saved, vec![new_port]);
    assert_eq!(world.launcher.spawn_count(), 1);
    drop(listener);
}

#[test]
fn switch_port_recovers_from_a_start_failure() {
    let dir = TempDir::new("gateway-switch-recover-start");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    world.http.fail_port(7997);
    world.launcher.fail_spawn_on(7997, 1);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::StartFailed { .. }
    ));
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7996, &mut |port| {
        saved.push(port);
        Ok(())
    });
    assert_eq!(
        outcome,
        PortSwitch::Switched {
            from: 7997,
            to: 7996
        }
    );
    assert_eq!(supervisor.port(), 7996);
    assert_eq!(saved, vec![7996]);
    assert_eq!(world.launcher.spawn_count(), 2);
}

#[test]
fn switch_port_to_the_same_port_is_unchanged() {
    let dir = TempDir::new("gateway-switch-same");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let mut saved = Vec::new();
    let outcome = supervisor.switch_port(7997, &mut |port| {
        saved.push(port);
        Ok(())
    });
    assert_eq!(outcome, PortSwitch::Unchanged { port: 7997 });
    assert!(saved.is_empty());
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn quit_stops_the_gateway_before_exiting_the_app() {
    let dir = TempDir::new("gateway-quit");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let _ = supervisor.start_or_attach();
    let mut quit_called = false;
    let mut shutdowns_at_quit = 0;
    let status = quit_app(&mut supervisor, &mut || {
        quit_called = true;
        shutdowns_at_quit = world.http.shutdown_calls().len();
    });
    assert_eq!(status.state, GatewayState::Stopped);
    assert!(quit_called);
    assert_eq!(shutdowns_at_quit, 1);
}

#[test]
fn a_real_fake_gateway_receives_the_instance_args_and_stops() {
    let _port_guard = PORT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = TempDir::new("gateway-real-process");
    let port = free_port();
    let state_dir = dir.path().join("fake-state");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::env::set_var("FAKE_GATEWAY_STATE_DIR", &state_dir);

    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python".to_string());
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("fake_gateway.py");
    assert!(script.is_file(), "missing fake gateway script");
    let program =
        GatewayProgram::with_prefix(python, vec![OsString::from("-I"), script.into_os_string()]);
    let paths = InstancePaths::under(dir.path());
    let mut supervisor = GatewaySupervisor::new(
        port,
        paths.clone(),
        Ok(program),
        Arc::new(HttpGateway::new()) as Arc<dyn GatewayHttp>,
        Box::new(SystemLauncher),
        Box::new(ThreadSleeper),
    );
    let status = supervisor.start_or_attach();
    assert_eq!(
        status.state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );

    let spawn_record = std::fs::read_dir(&state_dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("spawn-")
        })
        .expect("fake gateway spawn record");
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&spawn_record).unwrap()).unwrap();
    let recorded_args: Vec<&str> = record["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    let port_text = port.to_string();
    assert!(
        recorded_args
            .windows(2)
            .any(|pair| pair == ["--port", port_text.as_str()]),
        "{recorded_args:?}"
    );
    assert_eq!(
        record["login_history_env"].as_str().unwrap(),
        paths.login_history.to_string_lossy().as_ref()
    );
    let token = std::fs::read_to_string(&paths.control_token).unwrap();
    assert!(!recorded_args.iter().any(|arg| arg.contains(token.trim())));
    assert!(!record.to_string().contains(token.trim()));

    let stop = supervisor.stop(StopReason::UserRequested);
    assert_eq!(stop.state, GatewayState::Stopped);
    let shutdown: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(state_dir.join("shutdown.json")).unwrap())
            .unwrap();
    assert_eq!(shutdown["token_ok"], true);
    let log = std::fs::read_to_string(&stop.supervision_log).unwrap();
    assert!(!log.contains(token.trim()));
    std::env::remove_var("FAKE_GATEWAY_STATE_DIR");
}

#[test]
fn http_gateway_requires_the_gateway_health_contract() {
    use std::io::{Read, Write};

    let (port, listener) = occupied_port();
    let server = std::thread::spawn(move || {
        for body in [
            r#"{"status":"ok"}"#,
            r#"{"status":"ok","chat2api_version":"test"}"#,
        ] {
            let (mut stream, _) = listener.accept().expect("health request");
            let mut buffer = [0u8; 1024];
            let _ = stream.read(&mut buffer);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream
                .write_all(response.as_bytes())
                .expect("health response");
        }
    });
    let http = HttpGateway::new();
    let base = format!("http://127.0.0.1:{port}");
    assert!(http.health(&base).is_err(), "a non-gateway must not attach");
    assert!(
        http.health(&base).is_ok(),
        "ordinary health remains available for diagnostics"
    );
    server.join().expect("health server");
}

#[path = "common/desktop_identity.rs"]
mod desktop_identity;

#[path = "common/redirect.rs"]
mod redirect;

#[test]
fn http_gateway_rejects_redirects_without_contacting_the_target() {
    use std::time::Duration;
    use um_desktop::gateway::{GatewayHttp, HttpGateway};
    let body = r#"{"chat2api_version":"fixture","status":"ok","error":{"message":"redirect-body-marker"}}"#;
    redirect::assert_rejected(None, "/health", true, body, |base| {
        HttpGateway::with_timeout(Duration::from_secs(1))
            .health(base)
            .expect_err("a redirect must never be a healthy gateway")
    });
}

#[test]
fn http_gateway_rejects_a_redirect_without_location_and_a_valid_body() {
    use std::time::Duration;
    use um_desktop::gateway::{GatewayHttp, HttpGateway};
    let body = r#"{"chat2api_version":"fixture","status":"ok"}"#;
    redirect::assert_rejected(None, "/health", false, body, |base| {
        HttpGateway::with_timeout(Duration::from_secs(1))
            .health(base)
            .expect_err("a redirect must not satisfy the health contract")
    });
}

#[test]
fn http_gateway_shutdown_rejects_redirects_without_leaking_the_control_token() {
    use std::time::Duration;
    use um_desktop::gateway::{ControlToken, GatewayHttp, HttpGateway};
    let token = ControlToken::parse(&"cd".repeat(32)).expect("token");
    let token_text = token.expose().to_string();
    let body = r#"{"status":"ok","error":{"message":"redirect-body-marker"}}"#;
    redirect::assert_post_rejected("/admin/shutdown", &token_text, true, body, |base| {
        HttpGateway::with_timeout(Duration::from_secs(1))
            .shutdown(base, &token)
            .expect_err("a redirect must never shut down the gateway")
    });
}

#[path = "gateway/loopback.rs"]
mod loopback;

/// Real binary verification for #124. Run with
/// `UM_DESKTOP_REAL_GATEWAY=<path> cargo test --test gateway -- --ignored --nocapture`.
#[test]
#[ignore = "requires UM_DESKTOP_REAL_GATEWAY=<built um-gateway path>"]
fn a_real_gateway_starts_stops_switches_and_attaches_on_7999() {
    let _port_guard = PORT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(bin) = std::env::var_os("UM_DESKTOP_REAL_GATEWAY").map(PathBuf::from) else {
        panic!("set UM_DESKTOP_REAL_GATEWAY to the built um-gateway binary");
    };
    let dir = TempDir::new("gateway-real-supervisor");
    let paths = InstancePaths::under(dir.path());
    let http = Arc::new(HttpGateway::new());
    let mut supervisor = GatewaySupervisor::new(
        7999,
        paths.clone(),
        Ok(GatewayProgram::plain(bin)),
        Arc::clone(&http) as Arc<dyn GatewayHttp>,
        Box::new(loopback::Launcher::new()),
        Box::new(ThreadSleeper),
    );

    let started = supervisor.start_or_attach();
    assert_eq!(
        started.state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert_eq!(supervisor.child_count(), 1);
    assert!(http.health("http://127.0.0.1:7999").is_ok());

    let stopped = supervisor.stop(StopReason::UserRequested);
    assert_eq!(stopped.state, GatewayState::Stopped);
    assert_eq!(supervisor.child_count(), 0);
    assert!(http.health("http://127.0.0.1:7999").is_err());

    let restarted = supervisor.start_or_attach();
    assert_eq!(
        restarted.state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert!(http.health("http://127.0.0.1:7999").is_ok());

    let mut saved = Vec::new();
    let switched = supervisor.switch_port(7998, &mut |port| {
        saved.push(port);
        Ok(())
    });
    assert_eq!(
        switched,
        PortSwitch::Switched {
            from: 7999,
            to: 7998
        }
    );
    assert_eq!(supervisor.port(), 7998);
    assert!(http.health("http://127.0.0.1:7998").is_ok());
    assert!(http.health("http://127.0.0.1:7999").is_err());

    let (listener, occupied_port) = {
        let listener = TcpListener::bind(("127.0.0.1", 7997)).expect("occupy 7997");
        (listener, 7997)
    };
    let rejected = supervisor.switch_port(occupied_port, &mut |port| {
        saved.push(port);
        Ok(())
    });
    match rejected {
        PortSwitch::Rejected { from, to, reason } => {
            assert_eq!(from, 7998);
            assert_eq!(to, occupied_port);
            assert!(reason.contains(&occupied_port.to_string()), "{reason}");
        }
        other => panic!("an occupied port must be rejected, got {other:?}"),
    }
    assert_eq!(supervisor.port(), 7998);
    assert!(http.health("http://127.0.0.1:7998").is_ok());
    drop(listener);

    let custom = supervisor.switch_port(7997, &mut |port| {
        saved.push(port);
        Ok(())
    });
    assert_eq!(
        custom,
        PortSwitch::Switched {
            from: 7998,
            to: 7997,
        }
    );
    assert!(http.health("http://127.0.0.1:7997").is_ok());
    assert!(http.health("http://127.0.0.1:7998").is_err());

    let back = supervisor.switch_port(7999, &mut |port| {
        saved.push(port);
        Ok(())
    });
    assert_eq!(
        back,
        PortSwitch::Switched {
            from: 7997,
            to: 7999
        }
    );
    assert!(http.health("http://127.0.0.1:7999").is_ok());
    assert_eq!(saved, vec![7998, 7997, 7999]);

    let final_stop = supervisor.stop(StopReason::UserRequested);
    assert_eq!(final_stop.state, GatewayState::Stopped);
}

#[test]
#[ignore = "requires UM_DESKTOP_REAL_GATEWAY=<built um-gateway path>"]
fn a_real_gateway_is_attached_without_a_second_child() {
    let _port_guard = PORT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(bin) = std::env::var_os("UM_DESKTOP_REAL_GATEWAY").map(PathBuf::from) else {
        panic!("set UM_DESKTOP_REAL_GATEWAY to the built um-gateway binary");
    };
    let dir = TempDir::new("gateway-real-attach");
    let paths = InstancePaths::under(dir.path());
    let _token = ensure_control_token(&paths.control_token).expect("control token");
    let mut envs = gateway_env(&paths, None);
    envs.push((OsString::from("CHAT2API_NO_BROWSER"), OsString::from("1")));
    let launcher = loopback::Launcher::new();
    let mut child = launcher
        .spawn(
            &GatewayProgram::plain(bin),
            &gateway_args(7999, &paths),
            &envs,
            &paths.stderr_log,
        )
        .expect("start the external gateway");
    let http = HttpGateway::new();
    for _ in 0..200 {
        if http.health("http://127.0.0.1:7999").is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(http.health("http://127.0.0.1:7999").is_ok());

    let mut supervisor = GatewaySupervisor::new(
        7999,
        paths.clone(),
        Ok(GatewayProgram::plain("unused-gateway.exe")),
        Arc::new(HttpGateway::new()) as Arc<dyn GatewayHttp>,
        Box::new(loopback::Launcher::new()),
        Box::new(ThreadSleeper),
    );
    let attached = supervisor.start_or_attach();
    assert_eq!(
        attached.state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    );
    assert_eq!(supervisor.child_count(), 0);

    let stopped = supervisor.stop(StopReason::UserRequested);
    assert_eq!(stopped.state, GatewayState::Stopped);
    for _ in 0..50 {
        if child.try_wait().expect("wait external gateway").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        child.try_wait().expect("wait external gateway").is_some(),
        "the attached gateway must exit after /admin/shutdown"
    );
}

#[test]
fn restart_with_new_credentials_restarts_the_gateway_with_the_new_environment() {
    let dir = TempDir::new("gateway-restart-credentials");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let started = supervisor.start_or_attach();
    assert_eq!(
        started.state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    let first = world.launcher.record(0);
    assert!(!first
        .envs
        .iter()
        .any(|(key, _)| key == "CHAT2API_UM_ACCOUNT" || key == "CHAT2API_UM_PASSWORD"));

    let credentials = Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "super-secret".to_string(),
    };
    supervisor.set_credentials(Some(credentials.clone()));
    let restarted = supervisor.restart(StopReason::CredentialsChanged);
    assert_eq!(
        restarted.state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    assert_eq!(
        world.launcher.spawn_count(),
        2,
        "the old child must be replaced"
    );
    assert_eq!(world.http.shutdown_calls(), vec![7997]);
    let second = world.launcher.record(1);
    assert_eq!(
        second
            .envs
            .iter()
            .find(|(key, _)| key == "CHAT2API_UM_ACCOUNT")
            .map(|(_, value)| value.as_str()),
        Some("someone@um.edu.mo")
    );
    assert_eq!(
        second
            .envs
            .iter()
            .find(|(key, _)| key == "CHAT2API_UM_PASSWORD")
            .map(|(_, value)| value.as_str()),
        Some("super-secret")
    );

    let log = std::fs::read_to_string(&restarted.supervision_log).expect("supervision log");
    assert!(log.contains("\"event\":\"restart\""));
    assert!(!log.contains("super-secret"), "{log}");
    assert!(!log.contains("someone@um.edu.mo"), "{log}");
}

#[test]
fn restart_without_credentials_removes_the_environment_on_the_next_spawn() {
    let dir = TempDir::new("gateway-restart-clear");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.set_credentials(Some(Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "super-secret".to_string(),
    }));
    let _ = supervisor.start_or_attach();
    assert!(world
        .launcher
        .record(0)
        .envs
        .iter()
        .any(|(key, _)| key == "CHAT2API_UM_ACCOUNT"));

    supervisor.set_credentials(None);
    let restarted = supervisor.restart(StopReason::CredentialsChanged);
    assert_eq!(
        restarted.state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
    let second = world.launcher.record(1);
    assert!(!second
        .envs
        .iter()
        .any(|(key, _)| key == "CHAT2API_UM_ACCOUNT" || key == "CHAT2API_UM_PASSWORD"));
}

#[test]
fn load_control_token_reads_without_creating_a_token() {
    let dir = TempDir::new("gateway-load-token");
    let path = dir.path().join("instance").join("admin-control-token");
    assert!(um_desktop::gateway::load_control_token(&path).is_err());
    assert!(!path.exists(), "a status read must not create a token");

    let token = ensure_control_token(&path).expect("create token");
    let loaded = um_desktop::gateway::load_control_token(&path).expect("load token");
    assert_eq!(loaded.expose(), token.expose());

    std::fs::write(&path, "bad").unwrap();
    assert!(um_desktop::gateway::load_control_token(&path).is_err());
}

#[test]
fn a_start_failure_redacts_the_saved_credentials_from_stderr_and_log() {
    let dir = TempDir::new("gateway-credentials-redaction");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    supervisor.set_credentials(Some(Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "super-secret".to_string(),
    }));
    world
        .launcher
        .set_stderr_text("login someone@um.edu.mo with super-secret\n");
    world.http.fail_port(7997);
    world.launcher.fail_spawn_on(7997, 1);
    let status = supervisor.start_or_attach();
    match &status.state {
        GatewayState::StartFailed { reason, kind } => {
            assert_eq!(*kind, GatewayStartFailure::Exited { code: Some(1) });
            assert!(reason.contains("<redacted>"), "{reason}");
            assert!(!reason.contains("super-secret"), "{reason}");
            assert!(!reason.contains("someone@um.edu.mo"), "{reason}");
        }
        other => panic!("expected a start failure, got {other:?}"),
    }
    let log = std::fs::read_to_string(&status.supervision_log).expect("supervision log");
    assert!(!log.contains("super-secret"), "{log}");
    assert!(!log.contains("someone@um.edu.mo"), "{log}");
}

#[path = "gateway/maintenance.rs"]
mod maintenance;

#[test]
fn configured_capacity_reaches_the_child_and_only_unexpected_exit_recovers() {
    let dir = TempDir::new("limits-spawn");
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, 7997);
    let limits = um_gateway::config::DesktopLimits {
        concurrency: 3,
        queue: 8,
        first: 15,
        silence: 25,
        total: 120,
    };
    supervisor.set_limits(limits);
    supervisor.start_or_attach();
    let record = world.launcher.record(0);
    let args = record
        .args
        .windows(2)
        .find(|p| p[0] == "--desktop-limits")
        .unwrap();
    let sent: um_gateway::config::DesktopLimits = serde_json::from_str(&args[1]).unwrap();
    assert_eq!(sent, limits);
    world.launcher.process(0).lock().unwrap().exit = Some(ProcessExit { code: Some(31) });
    world.http.healthy.lock().unwrap().insert(7997, false);
    assert!(matches!(
        supervisor.monitor_exit(true).unwrap().state,
        GatewayState::Running { .. }
    ));
    assert_eq!(world.launcher.spawn_count(), 2);
    supervisor.stop(StopReason::UserRequested);
    assert!(supervisor.monitor_exit(true).is_none());
    assert_eq!(world.launcher.spawn_count(), 2);
    supervisor.start_or_attach();
    world.launcher.process(2).lock().unwrap().exit = Some(ProcessExit { code: Some(31) });
    assert_eq!(
        supervisor.monitor_exit(false).unwrap().state,
        GatewayState::Stopped
    );
    assert_eq!(world.launcher.spawn_count(), 3);
}
