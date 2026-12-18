use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use um_desktop::gateway::update::UpdateDrain;
use um_desktop::gateway::{
    ensure_control_token, ChildProcess, ControlToken, DrainAction, GatewayHttp, GatewayProgram,
    GatewayState, GatewaySupervisor, InstancePaths, Ownership, ProcessExit, ProcessLauncher,
    Sleeper,
};

mod common;
#[path = "common/gateway_ports.rs"]
mod gateway_ports;
use common::TempDir;
use gateway_ports::{free_port, occupied_port};

struct ChildState {
    id: u32,
    exit: Option<ProcessExit>,
    killed: bool,
    try_wait_calls: usize,
    exit_after_try_wait: Option<usize>,
}

enum WaitFailureEffect {
    Unconfirm,
    ChangeToken(String),
}

struct FakeChild {
    state: Arc<Mutex<ChildState>>,
}

impl ChildProcess for FakeChild {
    fn id(&self) -> u32 {
        self.state.lock().unwrap().id
    }

    fn try_wait(&mut self) -> Result<Option<ProcessExit>, String> {
        let mut state = self.state.lock().unwrap();
        state.try_wait_calls += 1;
        if state.exit.is_none() {
            if let Some(limit) = state.exit_after_try_wait {
                if state.try_wait_calls >= limit {
                    state.exit = Some(ProcessExit { code: Some(0) });
                }
            }
        }
        Ok(state.exit)
    }

    fn kill(&mut self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.killed = true;
        state.exit = Some(ProcessExit { code: Some(-1) });
        Ok(())
    }
}

struct HttpState {
    healthy: bool,
    unconfirmed: bool,
    accept_token: Option<String>,
    stopping: bool,
    drain_calls: Vec<(DrainAction, String)>,
    drain_counts: VecDeque<usize>,
    fail_wait: Option<String>,
    fail_cancel: Option<String>,
    fail_commit: Option<String>,
    commit_accepts: bool,
    commit_stops_health: bool,
    commit_exits_child: bool,
    lose_commit_reply: bool,
    lose_wait_reply: bool,
    wait_failure_effect: Option<WaitFailureEffect>,
    listener_down_after_polls: Option<usize>,
    listener_down_calls: usize,
    instance_health_calls: usize,
    exit_children_after_instance_health_calls: Option<usize>,
    shutdown_calls: usize,
}

impl Default for HttpState {
    fn default() -> Self {
        Self {
            healthy: false,
            unconfirmed: false,
            accept_token: None,
            stopping: false,
            drain_calls: Vec::new(),
            drain_counts: VecDeque::new(),
            fail_wait: None,
            fail_cancel: None,
            fail_commit: None,
            commit_accepts: true,
            commit_stops_health: true,
            commit_exits_child: true,
            lose_commit_reply: false,
            lose_wait_reply: false,
            wait_failure_effect: None,
            listener_down_after_polls: None,
            listener_down_calls: 0,
            instance_health_calls: 0,
            exit_children_after_instance_health_calls: None,
            shutdown_calls: 0,
        }
    }
}

struct FakeHttp {
    state: Mutex<HttpState>,
    children: Arc<Mutex<Vec<Arc<Mutex<ChildState>>>>>,
}

impl FakeHttp {
    fn new(children: Arc<Mutex<Vec<Arc<Mutex<ChildState>>>>>) -> Self {
        Self {
            state: Mutex::new(HttpState::default()),
            children,
        }
    }

    fn set_healthy(&self, healthy: bool) {
        self.state.lock().unwrap().healthy = healthy;
    }

    fn set_unconfirmed(&self, unconfirmed: bool) {
        self.state.lock().unwrap().unconfirmed = unconfirmed;
    }

    fn set_accept_token(&self, token: String) {
        self.state.lock().unwrap().accept_token = Some(token);
    }

    fn push_counts(&self, counts: impl IntoIterator<Item = usize>) {
        self.state.lock().unwrap().drain_counts.extend(counts);
    }

    fn fail_wait(&self, reason: &str) {
        self.state.lock().unwrap().fail_wait = Some(reason.to_string());
    }

    fn fail_cancel(&self, reason: &str) {
        self.state.lock().unwrap().fail_cancel = Some(reason.to_string());
    }

    fn fail_commit(&self, reason: &str) {
        self.state.lock().unwrap().fail_commit = Some(reason.to_string());
    }

    fn set_commit_exits_child(&self, exits: bool) {
        self.state.lock().unwrap().commit_exits_child = exits;
    }

    fn set_commit_stops_health(&self, stops: bool) {
        self.state.lock().unwrap().commit_stops_health = stops;
    }

    fn lose_commit_reply(&self) {
        self.state.lock().unwrap().lose_commit_reply = true;
    }

    fn lose_wait_reply(&self) {
        self.state.lock().unwrap().lose_wait_reply = true;
    }

    fn unconfirm_after_lost_wait(&self) {
        self.state.lock().unwrap().wait_failure_effect = Some(WaitFailureEffect::Unconfirm);
    }

    fn change_token_after_lost_wait(&self, token: &str) {
        self.state.lock().unwrap().wait_failure_effect =
            Some(WaitFailureEffect::ChangeToken(token.to_string()));
    }

    fn listener_down_after_polls(&self, polls: usize) {
        self.state.lock().unwrap().listener_down_after_polls = Some(polls);
    }

    fn instance_health_calls(&self) -> usize {
        self.state.lock().unwrap().instance_health_calls
    }

    fn exit_children_after_instance_health_calls(&self, calls: usize) {
        self.state
            .lock()
            .unwrap()
            .exit_children_after_instance_health_calls = Some(calls);
    }

    fn drain_calls(&self) -> Vec<(DrainAction, String)> {
        self.state.lock().unwrap().drain_calls.clone()
    }

    fn shutdown_calls(&self) -> usize {
        self.state.lock().unwrap().shutdown_calls
    }

    fn on_spawn(&self) {
        let mut state = self.state.lock().unwrap();
        state.healthy = true;
        state.stopping = false;
    }
}

impl GatewayHttp for FakeHttp {
    fn health(&self, _base_url: &str) -> Result<(), String> {
        if self.state.lock().unwrap().healthy {
            Ok(())
        } else {
            Err("fixture: gateway not healthy".to_string())
        }
    }

    fn instance_health(&self, _base_url: &str, token: &ControlToken) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.instance_health_calls += 1;
        if !state.healthy || state.unconfirmed {
            return Err("fixture: instance unconfirmed".to_string());
        }
        if let Some(expected) = state.accept_token.as_deref() {
            if token.expose() != expected {
                return Err("fixture: different control token".to_string());
            }
        }
        if let Some(limit) = state.exit_children_after_instance_health_calls {
            if state.instance_health_calls >= limit {
                for child in self.children.lock().unwrap().iter() {
                    child.lock().unwrap().exit = Some(ProcessExit { code: Some(0) });
                }
            }
        }
        Ok(())
    }

    fn shutdown(&self, _base_url: &str, _token: &ControlToken) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.shutdown_calls += 1;
        state.healthy = false;
        for child in self.children.lock().unwrap().iter() {
            child.lock().unwrap().exit = Some(ProcessExit { code: Some(0) });
        }
        Ok(())
    }

    fn port_switch_drain(
        &self,
        _base_url: &str,
        token: &ControlToken,
        lease: &str,
        action: DrainAction,
    ) -> Result<usize, String> {
        assert_eq!(lease.len(), 32);
        assert!(lease.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let mut state = self.state.lock().unwrap();
        if let Some(expected) = state.accept_token.as_deref() {
            if token.expose() != expected {
                return Err("fixture: different control token".to_string());
            }
        }
        state.drain_calls.push((action, lease.to_string()));
        if state.stopping {
            return Err("409 desktop drain conflict".to_string());
        }
        match action {
            DrainAction::Wait => {
                if state.lose_wait_reply {
                    if let Some(effect) = state.wait_failure_effect.take() {
                        match effect {
                            WaitFailureEffect::Unconfirm => state.unconfirmed = true,
                            WaitFailureEffect::ChangeToken(token) => {
                                state.accept_token = Some(token);
                            }
                        }
                    }
                    return Err("fixture: lost wait reply".to_string());
                }
                if let Some(reason) = state.fail_wait.as_ref() {
                    return Err(reason.clone());
                }
                Ok(state.drain_counts.pop_front().unwrap_or(0))
            }
            DrainAction::Cancel => {
                if let Some(reason) = state.fail_cancel.as_ref() {
                    return Err(reason.clone());
                }
                Ok(0)
            }
            DrainAction::Commit => {
                if let Some(reason) = state.fail_commit.as_ref() {
                    return Err(reason.clone());
                }
                if !state.commit_accepts {
                    return Err("fixture: commit rejected".to_string());
                }
                state.stopping = true;
                if state.commit_stops_health {
                    state.healthy = false;
                }
                if state.commit_exits_child {
                    for child in self.children.lock().unwrap().iter() {
                        child.lock().unwrap().exit = Some(ProcessExit { code: Some(0) });
                    }
                }
                if state.lose_commit_reply {
                    Err("fixture: lost commit reply".to_string())
                } else {
                    Ok(0)
                }
            }
        }
    }

    fn listener_down(&self, _base_url: &str) -> bool {
        let mut state = self.state.lock().unwrap();
        state.listener_down_calls += 1;
        if let Some(limit) = state.listener_down_after_polls {
            if state.listener_down_calls >= limit {
                state.healthy = false;
            }
        }
        let children = self.children.lock().unwrap();
        let child_exited = !children.is_empty()
            && children
                .iter()
                .all(|child| child.lock().unwrap().exit.is_some());
        !state.healthy || child_exited
    }
}

struct NoSleep {
    sleeps: AtomicUsize,
}

impl NoSleep {
    fn new() -> Self {
        Self {
            sleeps: AtomicUsize::new(0),
        }
    }
}

impl Sleeper for NoSleep {
    fn sleep(&self, _duration: Duration) {
        self.sleeps.fetch_add(1, Ordering::SeqCst);
    }
}

struct SharedSleeper(Arc<NoSleep>);

impl Sleeper for SharedSleeper {
    fn sleep(&self, duration: Duration) {
        self.0.sleep(duration);
    }
}

struct FakeLauncher {
    http: Arc<FakeHttp>,
    children: Arc<Mutex<Vec<Arc<Mutex<ChildState>>>>>,
    next_pid: AtomicU32,
    spawns: AtomicUsize,
}

impl FakeLauncher {
    fn new(http: Arc<FakeHttp>, children: Arc<Mutex<Vec<Arc<Mutex<ChildState>>>>>) -> Self {
        Self {
            http,
            children,
            next_pid: AtomicU32::new(100),
            spawns: AtomicUsize::new(0),
        }
    }

    fn spawn_count(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
    }

    fn child(&self, index: usize) -> Arc<Mutex<ChildState>> {
        Arc::clone(&self.children.lock().unwrap()[index])
    }
}

impl ProcessLauncher for FakeLauncher {
    fn spawn(
        &self,
        _program: &GatewayProgram,
        _args: &[OsString],
        _envs: &[(OsString, OsString)],
        stderr_log: &Path,
    ) -> Result<Box<dyn ChildProcess>, String> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        std::fs::write(stderr_log, "fixture gateway\n").ok();
        let state = Arc::new(Mutex::new(ChildState {
            id: self.next_pid.fetch_add(1, Ordering::SeqCst),
            exit: None,
            killed: false,
            try_wait_calls: 0,
            exit_after_try_wait: None,
        }));
        self.children.lock().unwrap().push(Arc::clone(&state));
        self.http.on_spawn();
        Ok(Box::new(FakeChild { state }))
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
        self.0.spawn(program, args, envs, stderr_log)
    }
}

struct FakeWorld {
    http: Arc<FakeHttp>,
    launcher: Arc<FakeLauncher>,
    sleeper: Arc<NoSleep>,
}

impl FakeWorld {
    fn new() -> Self {
        let children = Arc::new(Mutex::new(Vec::new()));
        let http = Arc::new(FakeHttp::new(Arc::clone(&children)));
        let launcher = Arc::new(FakeLauncher::new(Arc::clone(&http), Arc::clone(&children)));
        Self {
            http,
            launcher,
            sleeper: Arc::new(NoSleep::new()),
        }
    }

    fn supervisor(&self, dir: &TempDir, port: u16) -> GatewaySupervisor {
        GatewaySupervisor::new(
            port,
            InstancePaths::under(dir.path()),
            Ok(GatewayProgram::plain("fake-gateway.exe")),
            Arc::clone(&self.http) as Arc<dyn GatewayHttp>,
            Box::new(SharedLauncher(Arc::clone(&self.launcher))),
            Box::new(SharedSleeper(Arc::clone(&self.sleeper))),
        )
    }
}

fn seed_instance_token(dir: &TempDir) {
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().unwrap();
    ensure_control_token(&paths.control_token).unwrap();
}

fn start_managed(world: &FakeWorld, dir: &TempDir, port: u16) -> GatewaySupervisor {
    let mut supervisor = world.supervisor(dir, port);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    ));
    supervisor
}

fn start_attached(world: &FakeWorld, dir: &TempDir, port: u16) -> GatewaySupervisor {
    seed_instance_token(dir);
    world.http.set_healthy(true);
    let mut supervisor = world.supervisor(dir, port);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    ));
    let token = std::fs::read_to_string(supervisor.paths().control_token.clone())
        .unwrap()
        .trim()
        .to_string();
    world.http.set_accept_token(token);
    supervisor
}

#[test]
fn begin_drain_lost_wait_reply_cancels_same_lease_once() {
    let dir = TempDir::new("update-drain-begin-lost");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.lose_wait_reply();

    let mut drain = UpdateDrain::new(&mut supervisor);
    let error = drain.begin_drain().unwrap_err();
    assert!(error.contains("无法开始排空"), "{error}");
    assert!(error.contains("fixture: lost wait reply"), "{error}");

    let calls = world.http.drain_calls();
    assert_eq!(
        calls.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Cancel]
    );
    assert_eq!(calls[0].1, calls[1].1);
    assert_eq!(world.launcher.spawn_count(), 1);
    assert!(world.launcher.child(0).lock().unwrap().exit.is_none());

    drain.restore().unwrap();
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Cancel]
    );
    assert_eq!(world.launcher.spawn_count(), 1);
    drop(drain);
    assert_eq!(supervisor.child_count(), 1);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
}

#[test]
fn begin_drain_lost_wait_reply_unconfirmed_owner_sends_no_control_request() {
    let dir = TempDir::new("update-drain-begin-unconfirmed");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.lose_wait_reply();
    world
        .http
        .change_token_after_lost_wait("fixture: different control token");

    let mut drain = UpdateDrain::new(&mut supervisor);
    let error = drain.begin_drain().unwrap_err();
    assert!(error.contains("无法开始排空"), "{error}");
    assert!(error.contains("fixture: lost wait reply"), "{error}");
    assert!(!error.contains("取消排空失败"), "{error}");

    let calls = world.http.drain_calls();
    assert_eq!(
        calls.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![DrainAction::Wait]
    );
    assert!(drain.restore().is_err());
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait]
    );
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn begin_drain_lost_wait_reply_attached_unconfirmed_sends_no_control_request() {
    let dir = TempDir::new("update-drain-begin-attached-unconfirmed");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_attached(&world, &dir, port);
    world.http.lose_wait_reply();
    world.http.unconfirm_after_lost_wait();

    let mut drain = UpdateDrain::new(&mut supervisor);
    let error = drain.begin_drain().unwrap_err();
    assert!(error.contains("无法开始排空"), "{error}");
    assert!(error.contains("fixture: lost wait reply"), "{error}");
    assert!(!error.contains("取消排空失败"), "{error}");
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait]
    );
    assert!(drain.restore().is_err());
    assert_eq!(world.http.drain_calls().len(), 1);
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn begin_drain_lost_wait_reply_cancel_failure_is_not_reported_as_restored() {
    let dir = TempDir::new("update-drain-begin-cancel-failed");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.lose_wait_reply();
    world.http.fail_cancel("fixture cancel failed");

    let mut drain = UpdateDrain::new(&mut supervisor);
    let error = drain.begin_drain().unwrap_err();
    assert!(error.contains("无法开始排空"), "{error}");
    assert!(error.contains("fixture: lost wait reply"), "{error}");
    assert!(error.contains("取消排空失败"), "{error}");
    assert!(error.contains("fixture cancel failed"), "{error}");
    assert!(!error.contains("已取消"), "{error}");
    assert!(!error.contains("恢复接单"), "{error}");

    let calls = world.http.drain_calls();
    assert_eq!(
        calls.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Cancel]
    );
    assert_eq!(calls[0].1, calls[1].1);

    assert!(drain.restore().is_err());
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Cancel, DrainAction::Cancel]
    );
    assert_eq!(world.launcher.spawn_count(), 1);
    assert!(world.launcher.child(0).lock().unwrap().exit.is_none());
}

#[test]
fn begin_drain_lost_wait_reply_rechecks_child_after_health_probe() {
    let dir = TempDir::new("update-drain-begin-child-after-health");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.lose_wait_reply();
    world
        .http
        .exit_children_after_instance_health_calls(world.http.instance_health_calls() + 2);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let error = drain.begin_drain().unwrap_err();
    assert!(error.contains("无法开始排空"), "{error}");
    assert!(error.contains("fixture: lost wait reply"), "{error}");
    assert!(!error.contains("已取消"), "{error}");

    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait]
    );
    assert!(drain.restore().is_err());
    assert_eq!(world.http.drain_calls().len(), 1);
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn commit_failure_cancel_rechecks_child_after_health_probe() {
    let dir = TempDir::new("update-drain-commit-child-after-health");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.lose_commit_reply();
    world.http.set_commit_stops_health(false);
    world.http.set_commit_exits_child(false);
    let _replacement = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    world
        .http
        .exit_children_after_instance_health_calls(world.http.instance_health_calls() + 2);
    let error = drain.stop(&lease).unwrap_err();
    assert!(error.contains("端口仍被占用"), "{error}");
    assert!(drain.restore().is_err());
    drop(drain);

    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Wait, DrainAction::Commit]
    );
    assert!(matches!(
        supervisor.status().state,
        GatewayState::StopFailed { .. }
    ));
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn cancel_drain_rechecks_child_after_health_probe() {
    let dir = TempDir::new("update-drain-cancel-child-after-health");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([2]);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    world
        .http
        .exit_children_after_instance_health_calls(world.http.instance_health_calls() + 1);
    assert!(drain.cancel_drain(&lease).is_err());
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait]
    );
    assert!(drain.restore().is_err());
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn stop_rechecks_child_after_health_probe_before_commit() {
    let dir = TempDir::new("update-drain-stop-child-after-health");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    world
        .http
        .exit_children_after_instance_health_calls(world.http.instance_health_calls() + 1);
    assert!(drain.stop(&lease).is_err());
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Wait]
    );
    assert!(drain.restore().is_err());
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn restore_rechecks_child_after_health_probe_before_cancel() {
    let dir = TempDir::new("update-drain-restore-child-after-health");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    world
        .http
        .exit_children_after_instance_health_calls(world.http.instance_health_calls() + 1);
    assert!(drain.restore().is_err());
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait]
    );
    let _ = lease;
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn attached_restore_cancels_fresh_lease_without_requiring_pid() {
    let dir = TempDir::new("update-drain-attached-restore");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_attached(&world, &dir, port);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    let _lease = drain.begin_drain().unwrap().unwrap();
    drain.restore().unwrap();
    assert_eq!(drain.instance(), instance);
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Cancel]
    );
    assert_eq!(world.launcher.spawn_count(), 0);
    drop(drain);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    );
}

#[test]
fn lost_commit_reply_cancel_409_managed_confirms_child_exit() {
    let dir = TempDir::new("update-drain-commit-409-managed");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.lose_commit_reply();
    world.http.set_commit_stops_health(false);
    world.http.set_commit_exits_child(false);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    {
        let child = world.launcher.child(0);
        let mut child = child.lock().unwrap();
        child.exit_after_try_wait = Some(child.try_wait_calls + 6);
    }
    drain.stop(&lease).unwrap();
    assert_eq!(drain.instance(), instance);
    drop(drain);

    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(supervisor.status().state, GatewayState::Stopped);
    assert_eq!(world.launcher.spawn_count(), 1);
    let calls = world.http.drain_calls();
    assert_eq!(
        calls.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![
            DrainAction::Wait,
            DrainAction::Wait,
            DrainAction::Commit,
            DrainAction::Cancel
        ]
    );
}

#[test]
fn lost_commit_reply_cancel_409_attached_confirms_listener_down() {
    let dir = TempDir::new("update-drain-commit-409-attached");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_attached(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.lose_commit_reply();
    world.http.set_commit_stops_health(false);
    world.http.listener_down_after_polls(3);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    drain.stop(&lease).unwrap();
    assert_eq!(drain.instance(), instance);
    drop(drain);

    assert_eq!(supervisor.status().state, GatewayState::Stopped);
    assert_eq!(world.launcher.spawn_count(), 0);
    let calls = world.http.drain_calls();
    assert_eq!(
        calls.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![
            DrainAction::Wait,
            DrainAction::Wait,
            DrainAction::Commit,
            DrainAction::Cancel
        ]
    );
}

#[test]
fn lost_commit_reply_cancel_409_managed_timeout_refuses_stop() {
    let dir = TempDir::new("update-drain-commit-409-managed-timeout");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.lose_commit_reply();
    world.http.set_commit_stops_health(false);
    world.http.set_commit_exits_child(false);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    let error = drain.stop(&lease).unwrap_err();
    assert!(error.contains("取消排空失败"), "{error}");
    assert!(error.contains("无法确认进程退出"), "{error}");
    assert!(drain.restore().is_err());
    drop(drain);

    assert_eq!(supervisor.child_count(), 1);
    assert!(matches!(
        supervisor.status().state,
        GatewayState::StopFailed { .. }
    ));
    assert_eq!(world.launcher.spawn_count(), 1);
    let calls = world.http.drain_calls();
    assert_eq!(
        calls.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![
            DrainAction::Wait,
            DrainAction::Wait,
            DrainAction::Commit,
            DrainAction::Cancel
        ]
    );
}

#[test]
fn lost_commit_reply_cancel_409_attached_timeout_refuses_stop() {
    let dir = TempDir::new("update-drain-commit-409-attached-timeout");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_attached(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.lose_commit_reply();
    world.http.set_commit_stops_health(false);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    let error = drain.stop(&lease).unwrap_err();
    assert!(error.contains("取消排空失败"), "{error}");
    assert!(error.contains("无法确认进程退出"), "{error}");
    assert!(drain.restore().is_err());
    drop(drain);

    assert!(matches!(
        supervisor.status().state,
        GatewayState::StopFailed { .. }
    ));
    assert_eq!(world.launcher.spawn_count(), 0);
    let calls = world.http.drain_calls();
    assert_eq!(
        calls.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![
            DrainAction::Wait,
            DrainAction::Wait,
            DrainAction::Commit,
            DrainAction::Cancel
        ]
    );
}

#[test]
fn lost_commit_reply_cancel_409_managed_new_instance_port_fails_closed() {
    let dir = TempDir::new("update-drain-commit-409-managed-port");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.lose_commit_reply();
    world.http.set_commit_stops_health(false);
    world.http.set_commit_exits_child(false);
    let _replacement = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    {
        let child = world.launcher.child(0);
        let mut child = child.lock().unwrap();
        child.exit_after_try_wait = Some(child.try_wait_calls + 6);
    }
    let error = drain.stop(&lease).unwrap_err();
    assert!(error.contains("端口仍被占用"), "{error}");
    assert!(drain.restore().is_err());
    drop(drain);

    assert_eq!(supervisor.child_count(), 0);
    assert!(matches!(
        supervisor.status().state,
        GatewayState::StopFailed { .. }
    ));
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn lost_commit_reply_cancel_409_attached_new_instance_port_fails_closed() {
    let dir = TempDir::new("update-drain-commit-409-attached-port");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_attached(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.lose_commit_reply();
    world.http.set_commit_stops_health(false);
    world.http.listener_down_after_polls(2);
    let _replacement = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    let error = drain.stop(&lease).unwrap_err();
    assert!(error.contains("端口仍被占用"), "{error}");
    assert!(drain.restore().is_err());
    drop(drain);

    assert!(matches!(
        supervisor.status().state,
        GatewayState::StopFailed { .. }
    ));
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn running_gateway_drains_then_stops_and_reaps_its_child() {
    let dir = TempDir::new("update-drain-normal");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = world.supervisor(&dir, port);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    ));
    let token = std::fs::read_to_string(supervisor.paths().control_token.clone())
        .unwrap()
        .trim()
        .to_string();
    world.http.set_accept_token(token.clone());

    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    assert!(!instance.is_empty());
    assert!(!instance.contains(&token));

    let lease = drain
        .begin_drain()
        .expect("begin drain")
        .expect("running gateway must issue a lease");
    assert_eq!(lease.len(), 32);
    assert!(lease.bytes().all(|byte| byte.is_ascii_hexdigit()));

    world.http.push_counts([2, 1, 0]);
    assert_eq!(drain.in_flight(&lease).unwrap(), 2);
    assert_eq!(drain.in_flight(&lease).unwrap(), 1);
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    assert_eq!(drain.instance(), instance);

    drain.stop(&lease).expect("commit must confirm exit");
    assert_eq!(drain.instance(), instance);
    drop(drain);

    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(supervisor.status().state, GatewayState::Stopped);
    assert_eq!(world.launcher.spawn_count(), 1);
    let child = world.launcher.child(0);
    let child = child.lock().unwrap();
    assert!(!child.killed);
    assert!(child.try_wait_calls > 0);
    drop(child);

    let calls = world.http.drain_calls();
    assert_eq!(
        calls.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![
            DrainAction::Wait,
            DrainAction::Wait,
            DrainAction::Wait,
            DrainAction::Wait,
            DrainAction::Commit,
        ]
    );
    assert!(calls.iter().all(|(_, seen)| seen == &lease));
}

#[test]
fn stopped_free_port_returns_none_and_occupied_port_fails_closed() {
    let free_dir = TempDir::new("update-drain-stopped");
    let world = FakeWorld::new();
    let port = free_port();
    let mut supervisor = world.supervisor(&free_dir, port);
    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    assert_eq!(drain.begin_drain().unwrap(), None);
    assert_eq!(drain.instance(), instance);
    drain.restore().unwrap();
    drop(drain);
    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(world.launcher.spawn_count(), 0);
    assert!(world.http.drain_calls().is_empty());

    let occupied_dir = TempDir::new("update-drain-occupied");
    let world = FakeWorld::new();
    let (port, _listener) = occupied_port();
    let mut supervisor = world.supervisor(&occupied_dir, port);
    let mut drain = UpdateDrain::new(&mut supervisor);
    assert!(drain.begin_drain().is_err());
    drop(drain);
    assert_eq!(world.launcher.spawn_count(), 0);
    assert!(world.http.drain_calls().is_empty());

    let state_dir = TempDir::new("update-drain-port-in-use-state");
    let world = FakeWorld::new();
    let (port, _listener) = occupied_port();
    let mut supervisor = world.supervisor(&state_dir, port);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::PortInUse { .. }
    ));
    let mut drain = UpdateDrain::new(&mut supervisor);
    assert!(drain.begin_drain().is_err());
    drop(drain);
    assert_eq!(world.launcher.spawn_count(), 0);
    assert!(world.http.drain_calls().is_empty());
}

#[test]
fn lease_mismatch_and_nonzero_wait_never_commit() {
    let dir = TempDir::new("update-drain-lease");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([2, 1]);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert!(drain.in_flight("wrong-lease").is_err());
    assert!(drain.stop("wrong-lease").is_err());
    assert_eq!(drain.in_flight(&lease).unwrap(), 1);
    assert!(drain.stop(&lease).is_err());
    assert!(drain.cancel_drain("wrong-lease").is_err());
    drain.cancel_drain(&lease).unwrap();
    assert_eq!(
        world.http.drain_calls().last().map(|(action, _)| *action),
        Some(DrainAction::Cancel)
    );
    assert!(!world
        .http
        .drain_calls()
        .iter()
        .any(|(action, _)| *action == DrainAction::Commit));
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(supervisor.child_count(), 1);
}

#[test]
fn wait_failure_is_explicit_and_does_not_send_cancel_or_commit() {
    let dir = TempDir::new("update-drain-wait-failed");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    world.http.fail_wait("fixture wait failed");
    let error = drain.in_flight(&lease).unwrap_err();
    assert!(error.contains("fixture wait failed"), "{error}");
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Wait]
    );
    drain.cancel_drain(&lease).unwrap();
    assert_eq!(
        world.http.drain_calls().last().map(|(action, _)| *action),
        Some(DrainAction::Cancel)
    );
    assert_eq!(world.launcher.spawn_count(), 1);
    assert!(world.launcher.child(0).lock().unwrap().exit.is_none());
}

#[test]
fn stale_snapshot_after_zero_blocks_commit_cancel_and_restore() {
    let dir = TempDir::new("update-drain-stale");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    world.http.set_unconfirmed(true);

    assert_ne!(drain.instance(), instance);
    assert!(drain.stop(&lease).is_err());
    assert!(drain.cancel_drain(&lease).is_err());
    assert!(drain.restore().is_err());
    assert_eq!(
        world.http.drain_calls(),
        vec![
            (DrainAction::Wait, lease.clone()),
            (DrainAction::Wait, lease)
        ]
    );
    assert_eq!(world.http.shutdown_calls(), 0);
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(supervisor.child_count(), 1);
}

#[test]
fn identity_loss_on_attached_instance_blocks_management_requests() {
    let dir = TempDir::new("update-drain-identity");
    seed_instance_token(&dir);
    let port = free_port();
    let world = FakeWorld::new();
    world.http.set_healthy(true);
    let mut supervisor = world.supervisor(&dir, port);
    assert!(matches!(
        supervisor.start_or_attach().state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    ));
    let token = std::fs::read_to_string(supervisor.paths().control_token.clone())
        .unwrap()
        .trim()
        .to_string();
    world.http.set_accept_token(token.clone());

    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    assert!(!instance.contains(&token));
    let lease = drain.begin_drain().unwrap().unwrap();
    world.http.set_unconfirmed(true);

    assert_ne!(drain.instance(), instance);
    assert!(drain.in_flight(&lease).is_err());
    assert!(drain.cancel_drain(&lease).is_err());
    assert!(drain.stop(&lease).is_err());
    assert!(drain.restore().is_err());
    assert_eq!(world.http.drain_calls(), vec![(DrainAction::Wait, lease)]);
    assert_eq!(world.http.shutdown_calls(), 0);
    assert_eq!(world.launcher.spawn_count(), 0);
}

#[test]
fn cancel_releases_lease_and_reports_cancel_failure() {
    let dir = TempDir::new("update-drain-cancel");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([2, 0]);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    drain.cancel_drain(&lease).unwrap();
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Cancel]
    );
    assert!(drain.stop(&lease).is_err());
    assert_eq!(world.http.shutdown_calls(), 0);
    assert!(world.launcher.child(0).lock().unwrap().exit.is_none());

    let second = drain.begin_drain().unwrap().unwrap();
    world.http.fail_cancel("fixture cancel failed");
    let error = drain.cancel_drain(&second).unwrap_err();
    assert!(error.contains("取消排空失败"), "{error}");
    assert!(error.contains("fixture cancel failed"), "{error}");
    assert_eq!(
        world.http.drain_calls().last().map(|(action, _)| *action),
        Some(DrainAction::Cancel)
    );
    assert_eq!(world.http.shutdown_calls(), 0);
    assert!(world.launcher.child(0).lock().unwrap().exit.is_none());
    assert_eq!(world.launcher.spawn_count(), 1);
}

#[test]
fn lost_commit_reply_still_confirms_reaped_child() {
    let dir = TempDir::new("update-drain-lost-reply");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.lose_commit_reply();

    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    drain.stop(&lease).unwrap();
    assert_eq!(drain.instance(), instance);
    drop(drain);

    assert_eq!(supervisor.child_count(), 0);
    assert_eq!(supervisor.status().state, GatewayState::Stopped);
    assert_eq!(world.launcher.spawn_count(), 1);
    let child = world.launcher.child(0);
    assert!(!child.lock().unwrap().killed);
}

#[test]
fn accepted_commit_without_exit_is_not_reported_as_stopped() {
    let dir = TempDir::new("update-drain-commit-unconfirmed");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.lose_commit_reply();
    world.http.set_commit_exits_child(false);
    world.http.set_commit_stops_health(false);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    assert!(drain.stop(&lease).is_err());
    assert!(drain.restore().is_err());
    assert_eq!(world.launcher.spawn_count(), 1);
    assert!(world.launcher.child(0).lock().unwrap().exit.is_none());
    drop(drain);
    assert_eq!(supervisor.child_count(), 1);
    assert!(matches!(
        supervisor.status().state,
        GatewayState::StopFailed { .. }
    ));
    assert!(!world.launcher.child(0).lock().unwrap().killed);
}

#[test]
fn failed_commit_restores_accepting_without_duplicate_spawn() {
    let dir = TempDir::new("update-drain-commit-failed");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);
    world.http.fail_commit("fixture commit rejected");

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    let error = drain.stop(&lease).unwrap_err();
    assert!(error.contains("fixture commit rejected"), "{error}");
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![
            DrainAction::Wait,
            DrainAction::Wait,
            DrainAction::Commit,
            DrainAction::Cancel,
        ]
    );
    assert_eq!(world.launcher.spawn_count(), 1);
    assert!(world.launcher.child(0).lock().unwrap().exit.is_none());

    drain.restore().unwrap();
    assert_eq!(world.launcher.spawn_count(), 1);
    drop(drain);
    assert_eq!(supervisor.child_count(), 1);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
}

#[test]
fn restore_cancels_fresh_lease_after_rejected_stop_without_spawning() {
    let dir = TempDir::new("update-drain-restore-lease");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([2]);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    let lease = drain.begin_drain().unwrap().unwrap();
    assert!(drain.stop(&lease).is_err());
    assert_eq!(drain.instance(), instance);

    drain.restore().unwrap();
    assert_eq!(
        world
            .http
            .drain_calls()
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>(),
        vec![DrainAction::Wait, DrainAction::Cancel]
    );
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(drain.instance(), instance);
    drop(drain);
    assert_eq!(supervisor.child_count(), 1);
    assert_eq!(
        supervisor.status().state,
        GatewayState::Running {
            ownership: Ownership::Managed
        }
    );
}

#[test]
fn restore_after_confirmed_stop_spawns_once_and_is_idempotent() {
    let dir = TempDir::new("update-drain-restore");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let instance = drain.instance();
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    drain.stop(&lease).unwrap();
    assert_eq!(world.launcher.spawn_count(), 1);
    assert_eq!(drain.instance(), instance);
    drain.restore().unwrap();
    assert_eq!(world.launcher.spawn_count(), 2);
    assert_eq!(drain.instance(), instance);
    drain.restore().unwrap();
    assert_eq!(world.launcher.spawn_count(), 2);
    drop(drain);
    assert_eq!(supervisor.child_count(), 1);
}

#[test]
fn restore_refuses_to_spawn_when_port_was_taken_after_stop() {
    let dir = TempDir::new("update-drain-restore-occupied");
    let port = free_port();
    let world = FakeWorld::new();
    let mut supervisor = start_managed(&world, &dir, port);
    world.http.push_counts([0]);

    let mut drain = UpdateDrain::new(&mut supervisor);
    let lease = drain.begin_drain().unwrap().unwrap();
    assert_eq!(drain.in_flight(&lease).unwrap(), 0);
    drain.stop(&lease).unwrap();
    let _replacement = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();

    assert!(drain.restore().is_err());
    assert_eq!(world.launcher.spawn_count(), 1);
    drop(drain);
    assert_eq!(supervisor.child_count(), 0);
}
