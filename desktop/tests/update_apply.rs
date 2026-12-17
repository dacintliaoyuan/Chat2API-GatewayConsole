#[path = "../src/updates/apply.rs"]
mod apply;

use apply::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn digest(byte: char) -> String {
    std::iter::repeat_n(byte, 64).collect()
}

fn installed_identity() -> UpdateIdentity {
    UpdateIdentity::new(
        "1.2.0",
        Channel::Stable,
        PackageKind::Installer,
        digest('a'),
    )
}

fn portable_identity() -> UpdateIdentity {
    UpdateIdentity::new(
        "1.2.0-preview.1",
        Channel::Preview,
        PackageKind::Portable,
        digest('b'),
    )
}

struct State {
    events: Vec<String>,
    verify: VecDeque<Result<UpdateIdentity, String>>,
    last_verify: Option<UpdateIdentity>,
    verify_seen: Vec<String>,
    discard: Result<(), String>,
    discarded: Vec<StagedPackage>,
    defer: Result<(), String>,
    deferred: Vec<UpdateIdentity>,
    instance: String,
    begin: Option<Result<Option<DrainLease>, String>>,
    in_flight: VecDeque<Result<usize, String>>,
    cancel_drain: Result<(), String>,
    cancel_leases: Vec<DrainLease>,
    stop: Result<(), String>,
    stop_leases: Vec<DrainLease>,
    restore: Result<(), String>,
    restore_calls: usize,
    prepare: Result<HelperTicket, String>,
    handoff: Result<(), String>,
    handed_off: Vec<StagedPackage>,
    elapsed: Duration,
    wait_step: Duration,
    wait_calls: usize,
    cancel: Arc<AtomicBool>,
    cancel_on_wait: Option<usize>,
    cancel_on_event: Option<(String, usize)>,
    switch_instance_on_wait: Option<usize>,
    switch_instance_on_event: Option<(String, usize)>,
    switch_instance_to: String,
    change_package_on_event: Option<(String, usize, UpdateIdentity)>,
    instance_calls: usize,
    cancel_on_instance: Option<usize>,
    running: bool,
    drained: bool,
    stopped: bool,
}

impl State {
    fn new(cancel: Arc<AtomicBool>) -> Self {
        Self {
            events: Vec::new(),
            verify: VecDeque::new(),
            last_verify: None,
            verify_seen: Vec::new(),
            discard: Ok(()),
            discarded: Vec::new(),
            defer: Ok(()),
            deferred: Vec::new(),
            instance: "instance-a".into(),
            begin: None,
            in_flight: VecDeque::new(),
            cancel_drain: Ok(()),
            cancel_leases: Vec::new(),
            stop: Ok(()),
            stop_leases: Vec::new(),
            restore: Ok(()),
            restore_calls: 0,
            prepare: Ok(HelperTicket::new("ticket-1")),
            handoff: Ok(()),
            handed_off: Vec::new(),
            elapsed: Duration::ZERO,
            wait_step: Duration::from_secs(1),
            wait_calls: 0,
            cancel,
            cancel_on_wait: None,
            cancel_on_event: None,
            switch_instance_on_wait: None,
            switch_instance_on_event: None,
            switch_instance_to: "instance-b".into(),
            change_package_on_event: None,
            instance_calls: 0,
            cancel_on_instance: None,
            running: true,
            drained: false,
            stopped: false,
        }
    }

    fn record(&mut self, event: &str) {
        self.events.push(event.to_string());
        let occurrence = self
            .events
            .iter()
            .filter(|recorded| recorded.as_str() == event)
            .count();
        if let Some((name, at)) = &self.cancel_on_event {
            if name == event && *at == occurrence {
                self.cancel.store(true, Ordering::Release);
            }
        }
        if let Some((name, at)) = &self.switch_instance_on_event {
            if name == event && *at == occurrence {
                self.instance = self.switch_instance_to.clone();
            }
        }
        if let Some((name, at, identity)) = &self.change_package_on_event {
            if name == event && *at == occurrence {
                self.last_verify = Some(identity.clone());
            }
        }
    }
}

struct Fixture {
    state: Rc<RefCell<State>>,
    cancel: Arc<AtomicBool>,
}

impl Fixture {
    fn new() -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let state = Rc::new(RefCell::new(State::new(cancel.clone())));
        Self { state, cancel }
    }

    fn packages(&self) -> Packages {
        Packages(self.state.clone())
    }

    fn gateway(&self) -> Gateway {
        Gateway(self.state.clone())
    }

    fn helper(&self) -> Helper {
        Helper(self.state.clone())
    }

    fn preferences(&self) -> Preferences {
        Preferences(self.state.clone())
    }

    fn wait(&self) -> Wait {
        Wait(self.state.clone())
    }

    fn events(&self) -> Vec<String> {
        self.state.borrow().events.clone()
    }
}

fn run(
    fixture: &Fixture,
    package: StagedPackage,
    choice: UserChoice,
    deadline: Duration,
    progress: &mut dyn FnMut(InstallProgress),
) -> InstallOutcome {
    let mut packages = fixture.packages();
    let mut gateway = fixture.gateway();
    let mut helper = fixture.helper();
    let mut preferences = fixture.preferences();
    let mut wait = fixture.wait();
    let mut context = InstallContext {
        packages: &mut packages,
        gateway: &mut gateway,
        helper: &mut helper,
        preferences: &mut preferences,
        wait: &mut wait,
        cancel: &fixture.cancel,
        drain_deadline: deadline,
    };
    install(&mut context, package, choice, progress)
}

#[derive(Clone)]
struct Packages(Rc<RefCell<State>>);

impl PackageStore for Packages {
    fn verify(&mut self, package: &StagedPackage) -> Result<UpdateIdentity, String> {
        let mut state = self.0.borrow_mut();
        state.verify_seen.push(package.id().to_string());
        state.record("verify");
        if let Some(reply) = state.verify.pop_front() {
            if let Ok(identity) = &reply {
                state.last_verify = Some(identity.clone());
            }
            reply
        } else if let Some(identity) = &state.last_verify {
            Ok(identity.clone())
        } else {
            Err("missing verify reply".into())
        }
    }

    fn discard(&mut self, package: StagedPackage) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        state.discarded.push(package);
        state.record("discard");
        state.discard.clone()
    }
}

#[derive(Clone)]
struct Preferences(Rc<RefCell<State>>);

impl UpdatePreferences for Preferences {
    fn defer(&mut self, identity: &UpdateIdentity) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        state.deferred.push(identity.clone());
        state.record("defer");
        state.defer.clone()
    }
}

#[derive(Clone)]
struct Gateway(Rc<RefCell<State>>);

impl GatewayDrain for Gateway {
    fn instance(&self) -> InstanceId {
        let mut state = self.0.borrow_mut();
        state.instance_calls += 1;
        if state.cancel_on_instance == Some(state.instance_calls) {
            state.cancel.store(true, Ordering::Release);
        }
        InstanceId::new(state.instance.clone())
    }

    fn begin_drain(&mut self) -> Result<Option<DrainLease>, String> {
        let mut state = self.0.borrow_mut();
        state.record("begin_drain");
        if let Some(reply) = state.begin.clone() {
            return reply;
        }
        if state.running {
            state.drained = true;
            Ok(Some(DrainLease::new("lease-1")))
        } else {
            Ok(None)
        }
    }

    fn in_flight(&mut self, lease: &DrainLease) -> Result<usize, String> {
        let mut state = self.0.borrow_mut();
        state.record("in_flight");
        assert_eq!(lease.raw(), "lease-1");
        state.in_flight.pop_front().unwrap_or(Ok(0))
    }

    fn cancel_drain(&mut self, lease: &DrainLease) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        state.cancel_leases.push(lease.clone());
        state.record("cancel_drain");
        state.cancel_drain.clone()
    }

    fn stop(&mut self, lease: &DrainLease) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        state.stop_leases.push(lease.clone());
        state.record("stop");
        if state.stop.is_ok() {
            state.stopped = true;
        }
        state.stop.clone()
    }

    fn restore(&mut self) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        state.restore_calls += 1;
        state.record("restore");
        if state.restore.is_ok() {
            state.running = true;
            state.stopped = false;
        }
        state.restore.clone()
    }
}

#[derive(Clone)]
struct Helper(Rc<RefCell<State>>);

impl InstallHelper for Helper {
    fn prepare(&mut self) -> Result<HelperTicket, String> {
        let mut state = self.0.borrow_mut();
        state.record("prepare");
        state.prepare.clone()
    }

    fn handoff(
        &mut self,
        ticket: HelperTicket,
        package: StagedPackage,
    ) -> Result<(), (StagedPackage, String)> {
        let mut state = self.0.borrow_mut();
        state.record("handoff");
        assert_eq!(ticket.raw(), "ticket-1");
        if state.handoff.is_ok() {
            state.handed_off.push(package);
            Ok(())
        } else {
            Err((package, state.handoff.clone().unwrap_err()))
        }
    }
}

#[derive(Clone)]
struct Wait(Rc<RefCell<State>>);

impl DrainWait for Wait {
    fn elapsed(&self) -> Duration {
        self.0.borrow().elapsed
    }

    fn wait(&mut self, remaining: Duration) {
        let mut state = self.0.borrow_mut();
        state.record("wait");
        let step = state.wait_step.min(remaining);
        state.elapsed += step;
        state.wait_calls += 1;
        if state.cancel_on_wait == Some(state.wait_calls) {
            state.cancel.store(true, Ordering::Release);
        }
        if state.switch_instance_on_wait == Some(state.wait_calls) {
            state.instance = state.switch_instance_to.clone();
        }
    }
}

fn outcome_error(outcome: &InstallOutcome) -> ApplyError {
    match outcome {
        InstallOutcome::Rejected { error, .. } | InstallOutcome::Aborted { error, .. } => *error,
        other => panic!("期望失败结果，实际为 {other:?}"),
    }
}

#[test]
fn confirmed_installed_update_drains_then_hands_off() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.extend([Ok(2), Ok(1), Ok(0)]);
    }
    let package = StagedPackage::new("staged-installer");
    let mut progress = Vec::new();
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Confirm {
            identity: identity.clone(),
        },
        Duration::from_secs(10),
        &mut |step| progress.push(step),
    );
    assert_eq!(
        outcome,
        InstallOutcome::HandedOff {
            identity: identity.clone()
        }
    );
    assert!(outcome.allows_app_exit());
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "wait",
            "in_flight",
            "wait",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "verify",
            "handoff",
        ]
    );
    assert_eq!(
        progress,
        vec![
            InstallProgress::Verifying,
            InstallProgress::Draining { in_flight: 2 },
            InstallProgress::Draining { in_flight: 1 },
            InstallProgress::Draining { in_flight: 0 },
            InstallProgress::Checkpoint,
            InstallProgress::HelperPreparing,
            InstallProgress::Stopping,
            InstallProgress::HandingOff,
        ]
    );
    let state = fixture.state.borrow();
    assert_eq!(
        state.verify_seen,
        vec!["staged-installer", "staged-installer", "staged-installer"]
    );
    assert!(state.discarded.is_empty(), "交接成功后不得清理助手持有的包");
    assert_eq!(state.handed_off, vec![package]);
    assert!(state.cancel_leases.is_empty());
    assert_eq!(state.restore_calls, 0);
}

#[test]
fn confirmed_portable_update_without_running_gateway_skips_drain_and_stop() {
    let fixture = Fixture::new();
    let identity = portable_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.running = false;
        state.verify.push_back(Ok(identity.clone()));
        state.verify.push_back(Ok(identity.clone()));
    }
    let package = StagedPackage::new("staged-portable");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Confirm {
            identity: identity.clone(),
        },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::HandedOff {
            identity: identity.clone()
        }
    );
    assert!(outcome.allows_app_exit());
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "verify",
            "prepare",
            "verify",
            "handoff",
        ]
    );
    let state = fixture.state.borrow();
    assert!(state.stop_leases.is_empty());
    assert!(state.cancel_leases.is_empty());
    assert_eq!(state.restore_calls, 0);
    assert!(state.discarded.is_empty());
    assert_eq!(state.handed_off, vec![package]);
}

#[test]
fn cancel_choice_touches_nothing() {
    let fixture = Fixture::new();
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Cancel,
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(outcome, InstallOutcome::Cancelled { package });
    assert!(!outcome.allows_app_exit());
    assert!(fixture.events().is_empty());
}

#[test]
fn cancel_before_start_returns_cancelled_without_verify_or_drain() {
    let fixture = Fixture::new();
    fixture.cancel.store(true, Ordering::Release);
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Confirm {
            identity: installed_identity(),
        },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(outcome, InstallOutcome::Cancelled { package });
    assert!(fixture.events().is_empty());
}

#[test]
fn cancel_during_initial_verify_returns_cancelled_without_draining() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.cancel_on_event = Some(("verify".into(), 1));
    }
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(outcome, InstallOutcome::Cancelled { package });
    assert_eq!(fixture.events(), vec!["verify"]);
    let state = fixture.state.borrow();
    assert!(state.cancel_leases.is_empty());
    assert!(state.stop_leases.is_empty());
    assert!(state.discarded.is_empty());
}

#[test]
fn defer_saves_preference_without_stopping_gateway() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Defer {
            identity: identity.clone(),
        },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(outcome, InstallOutcome::Deferred { package });
    assert!(!outcome.allows_app_exit());
    assert_eq!(fixture.events(), vec!["defer"]);
    let state = fixture.state.borrow();
    assert_eq!(state.deferred, vec![identity]);
    assert!(state.stop_leases.is_empty());
    assert!(state.handed_off.is_empty());
}

#[test]
fn defer_save_failure_is_explicit_and_touches_nothing_else() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    fixture.state.borrow_mut().defer = Err("C:/private/preferences.json 写入失败".into());
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Defer { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Rejected {
            package,
            error: ApplyError::new(ApplyErrorKind::PreferenceSaveFailed),
        }
    );
    assert!(!outcome.allows_app_exit());
    assert_eq!(fixture.events(), vec!["defer"]);
    let message = outcome_error(&outcome).to_string();
    assert!(!message.contains("private"));
    assert!(!message.contains("preferences.json"));
}

#[test]
fn stale_confirmation_cannot_install_another_package() {
    let base = installed_identity();
    let variants = [
        UpdateIdentity::new("1.2.1", base.channel, base.package, base.digest.clone()),
        UpdateIdentity::new(
            base.version.clone(),
            Channel::Preview,
            base.package,
            base.digest.clone(),
        ),
        UpdateIdentity::new(
            base.version.clone(),
            base.channel,
            PackageKind::Portable,
            base.digest.clone(),
        ),
        UpdateIdentity::new(
            base.version.clone(),
            base.channel,
            base.package,
            digest('c'),
        ),
    ];
    for actual in variants {
        let fixture = Fixture::new();
        fixture.state.borrow_mut().verify.push_back(Ok(actual));
        let package = StagedPackage::new("staged-installer");
        let outcome = run(
            &fixture,
            package.clone(),
            UserChoice::Confirm {
                identity: base.clone(),
            },
            Duration::from_secs(10),
            &mut |_| {},
        );
        assert_eq!(
            outcome,
            InstallOutcome::Rejected {
                package,
                error: ApplyError::new(ApplyErrorKind::ConfirmationMismatch),
            }
        );
        assert_eq!(fixture.events(), vec!["verify"]);
    }
}

#[test]
fn package_verify_failure_rejects_before_drain() {
    let fixture = Fixture::new();
    fixture
        .state
        .borrow_mut()
        .verify
        .push_back(Err("C:/secret/body".into()));
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Confirm {
            identity: installed_identity(),
        },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Rejected {
            package,
            error: ApplyError::new(ApplyErrorKind::PackageVerifyFailed),
        }
    );
    assert_eq!(fixture.events(), vec!["verify"]);
    assert!(!outcome_error(&outcome).to_string().contains("secret"));
}

#[test]
fn drain_begin_failure_leaves_gateway_untouched() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.begin = Some(Err("cannot acquire lease".into()));
    }
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Rejected {
            package,
            error: ApplyError::new(ApplyErrorKind::DrainBeginFailed),
        }
    );
    assert_eq!(fixture.events(), vec!["verify", "begin_drain"]);
    let state = fixture.state.borrow();
    assert!(state.discarded.is_empty());
    assert!(state.stop_leases.is_empty());
}

#[test]
fn gateway_process_switch_during_begin_drain_aborts_before_querying_or_stopping() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.switch_instance_on_event = Some(("begin_drain".into(), 1));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec!["verify", "begin_drain", "cancel_drain", "discard"]
    );
    let state = fixture.state.borrow();
    assert!(state.stop_leases.is_empty());
    assert_eq!(state.restore_calls, 0);
    assert_eq!(state.instance, "instance-b");
}

#[test]
fn in_flight_query_failure_cancels_drain_and_reports_restored() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Err("socket path".into()));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InFlightQueryFailed),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "cancel_drain",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().stop_leases.is_empty());
}

#[test]
fn drain_timeout_after_multiple_waits_never_stops_gateway() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.extend([Ok(3), Ok(2), Ok(1)]);
        state.wait_step = Duration::from_secs(4);
    }
    let mut progress = Vec::new();
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |step| progress.push(step),
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::DrainTimeout),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "wait",
            "in_flight",
            "wait",
            "in_flight",
            "wait",
            "cancel_drain",
            "discard",
        ]
    );
    assert_eq!(
        progress,
        vec![
            InstallProgress::Verifying,
            InstallProgress::Draining { in_flight: 3 },
            InstallProgress::Draining { in_flight: 2 },
            InstallProgress::Draining { in_flight: 1 },
        ]
    );
    let state = fixture.state.borrow();
    assert!(state.stop_leases.is_empty());
    assert_eq!(state.restore_calls, 0);
}

#[test]
fn cancel_during_wait_cancels_drain_without_stopping() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(1));
        state.cancel_on_wait = Some(1);
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "wait",
            "cancel_drain",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().stop_leases.is_empty());
}

#[test]
fn package_changing_while_waiting_aborts_at_checkpoint() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    let changed = UpdateIdentity::new(
        identity.version.clone(),
        identity.channel,
        identity.package,
        digest('d'),
    );
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.extend([Ok(1), Ok(0)]);
        state.verify.push_back(Ok(changed));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::PackageChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "wait",
            "in_flight",
            "verify",
            "cancel_drain",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert!(state.stop_leases.is_empty());
    assert!(state.handed_off.is_empty());
}

#[test]
fn package_changing_during_helper_prepare_restores_stopped_gateway_without_handoff() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    let changed = UpdateIdentity::new(
        identity.version.clone(),
        identity.channel,
        identity.package,
        digest('d'),
    );
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
        state.change_package_on_event = Some(("prepare".into(), 1, changed));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::PackageChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "verify",
            "restore",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert_eq!(state.restore_calls, 1);
    assert!(!state.stopped);
    assert!(state.handed_off.is_empty());
}

#[test]
fn package_changing_during_stop_restores_stopped_gateway_without_handoff() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    let changed = UpdateIdentity::new(
        identity.version.clone(),
        identity.channel,
        identity.package,
        digest('e'),
    );
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
        state.change_package_on_event = Some(("stop".into(), 1, changed));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::PackageChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "verify",
            "restore",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert_eq!(state.restore_calls, 1);
    assert!(!state.stopped);
    assert!(state.handed_off.is_empty());
}

#[test]
fn handoff_verification_failure_restores_stopped_gateway_without_handoff() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
        state
            .verify
            .push_back(Err("C:/private/staged-installer.exe changed".into()));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::PackageVerifyFailed),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "verify",
            "restore",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert_eq!(state.restore_calls, 1);
    assert!(!state.stopped);
    assert!(state.handed_off.is_empty());
    assert!(!outcome_error(&outcome).to_string().contains("private"));
}

#[test]
fn cancel_at_checkpoint_aborts_before_helper() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.cancel_on_event = Some(("verify".into(), 2));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "cancel_drain",
            "discard",
        ]
    );
}

#[test]
fn gateway_process_switch_while_waiting_aborts_without_stopping_new_instance() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.extend([Ok(1), Ok(0)]);
        state.switch_instance_on_wait = Some(1);
        state.cancel_drain = Err("stale lease".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "wait",
            "cancel_drain",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert!(state.stop_leases.is_empty());
    assert_eq!(state.restore_calls, 0);
    assert_eq!(state.instance, "instance-b");
}

#[test]
fn gateway_process_switch_at_checkpoint_aborts_without_stopping() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.switch_instance_on_event = Some(("in_flight".into(), 1));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "cancel_drain",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().stop_leases.is_empty());
}

#[test]
fn helper_not_ready_cancels_drain_and_never_stops() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.prepare = Err("C:/secret/helper.exe".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::HelperNotReady),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "cancel_drain",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().stop_leases.is_empty());
    let message = outcome_error(&outcome).to_string();
    assert!(!message.contains("secret"));
    assert!(!message.contains("helper.exe"));
}

#[test]
fn stop_failure_restores_old_service() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.stop = Err("stop failed".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::StopFailed),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "restore",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().handed_off.is_empty());
}

#[test]
fn stop_and_restore_failure_reports_rollback_failed() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.stop = Err("stop failed".into());
        state.restore = Err("restore failed".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    match &outcome {
        InstallOutcome::Aborted { error, recovery } => {
            assert_eq!(error.kind(), ApplyErrorKind::StopFailed);
            assert!(!recovery.service_restored);
            assert!(recovery.package_cleaned);
            assert_eq!(recovery.status(), RecoveryStatus::RollbackFailed);
        }
        other => panic!("期望回滚失败，实际为 {other:?}"),
    }
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "restore",
            "discard",
        ]
    );
}

#[test]
fn handoff_failure_restores_service_and_cleans_package() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.handoff = Err("helper rejected".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::HandoffFailed),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "verify",
            "handoff",
            "restore",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().handed_off.is_empty());
}

#[test]
fn handoff_failure_and_cleanup_failure_reports_cleanup_failed() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.handoff = Err("helper rejected".into());
        state.discard = Err("C:/private/staged.exe".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    match &outcome {
        InstallOutcome::Aborted { error, recovery } => {
            assert_eq!(error.kind(), ApplyErrorKind::HandoffFailed);
            assert!(recovery.service_restored);
            assert!(!recovery.package_cleaned);
            assert_eq!(recovery.status(), RecoveryStatus::CleanupFailed);
        }
        other => panic!("期望清理失败，实际为 {other:?}"),
    }
    assert!(!outcome_error(&outcome).to_string().contains("private"));
}

#[test]
fn handoff_and_restore_failure_reports_rollback_failed() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.handoff = Err("helper rejected".into());
        state.restore = Err("restore failed".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    match &outcome {
        InstallOutcome::Aborted { error, recovery } => {
            assert_eq!(error.kind(), ApplyErrorKind::HandoffFailed);
            assert!(!recovery.service_restored);
            assert_eq!(recovery.status(), RecoveryStatus::RollbackFailed);
        }
        other => panic!("期望回滚失败，实际为 {other:?}"),
    }
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "verify",
            "handoff",
            "restore",
            "discard",
        ]
    );
}

#[test]
fn cancel_drain_failure_reports_rollback_failed() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.prepare = Err("helper not ready".into());
        state.cancel_drain = Err("admission restore failed".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    match &outcome {
        InstallOutcome::Aborted { error, recovery } => {
            assert_eq!(error.kind(), ApplyErrorKind::HelperNotReady);
            assert!(!recovery.service_restored);
            assert_eq!(recovery.status(), RecoveryStatus::RollbackFailed);
        }
        other => panic!("期望回滚失败，实际为 {other:?}"),
    }
}

#[test]
fn failure_without_running_gateway_never_starts_it() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.running = false;
        state.verify.push_back(Ok(identity.clone()));
        state.prepare = Err("helper not ready".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::HelperNotReady),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec!["verify", "begin_drain", "verify", "prepare", "discard"]
    );
    let state = fixture.state.borrow();
    assert_eq!(state.restore_calls, 0);
    assert!(state.stop_leases.is_empty());
    assert!(!state.running);
}

#[test]
fn cancel_after_stop_restores_service_before_handoff() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.cancel_on_event = Some(("stop".into(), 1));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "restore",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().handed_off.is_empty());
}

#[test]
fn cancel_after_helper_preparing_progress_never_prepares_helper() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
    }
    let cancel = fixture.cancel.clone();
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |step| {
            if step == InstallProgress::HelperPreparing {
                cancel.store(true, Ordering::Release);
            }
        },
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "cancel_drain",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().stop_leases.is_empty());
}

#[test]
fn cancel_after_stopping_progress_never_stops_gateway() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
    }
    let cancel = fixture.cancel.clone();
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |step| {
            if step == InstallProgress::Stopping {
                cancel.store(true, Ordering::Release);
            }
        },
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "cancel_drain",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().stop_leases.is_empty());
    assert_eq!(fixture.state.borrow().restore_calls, 0);
}

#[test]
fn cancel_after_handing_off_progress_restores_and_never_hands_off() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
    }
    let cancel = fixture.cancel.clone();
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |step| {
            if step == InstallProgress::HandingOff {
                cancel.store(true, Ordering::Release);
            }
        },
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "restore",
            "discard",
        ]
    );
    assert!(fixture.state.borrow().handed_off.is_empty());
}

#[test]
fn gateway_process_switch_during_helper_prepare_aborts_without_stopping() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
        state.switch_instance_on_event = Some(("prepare".into(), 1));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "cancel_drain",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert!(state.stop_leases.is_empty());
    assert_eq!(state.restore_calls, 0);
    assert!(state.handed_off.is_empty());
}

#[test]
fn gateway_process_switch_during_stop_aborts_without_restoring_or_handing_off() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
        state.switch_instance_on_event = Some(("stop".into(), 1));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "cancel_drain",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert_eq!(state.restore_calls, 0);
    assert!(state.handed_off.is_empty());
}

#[test]
fn gateway_process_switch_after_stopping_progress_aborts_without_stopping() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
    }
    let state = fixture.state.clone();
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |step| {
            if step == InstallProgress::Stopping {
                state.borrow_mut().instance = "instance-b".into();
            }
        },
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "cancel_drain",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert!(state.stop_leases.is_empty());
    assert_eq!(state.restore_calls, 0);
    assert!(state.handed_off.is_empty());
}

#[test]
fn gateway_process_switch_after_handing_off_progress_aborts_without_handoff() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
    }
    let state = fixture.state.clone();
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |step| {
            if step == InstallProgress::HandingOff {
                state.borrow_mut().instance = "instance-b".into();
            }
        },
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "cancel_drain",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert_eq!(state.restore_calls, 0);
    assert!(state.handed_off.is_empty());
}

#[test]
fn gateway_process_switch_after_helper_preparing_progress_aborts_before_prepare() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
    }
    let state = fixture.state.clone();
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |step| {
            if step == InstallProgress::HelperPreparing {
                state.borrow_mut().instance = "instance-b".into();
            }
        },
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "cancel_drain",
            "discard",
        ]
    );
    let state = fixture.state.borrow();
    assert!(state.stop_leases.is_empty());
    assert_eq!(state.restore_calls, 0);
    assert!(state.handed_off.is_empty());
}

#[test]
fn cancel_during_in_flight_query_failure_reports_cancelled() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Err("query failed".into()));
        state.cancel_on_event = Some(("in_flight".into(), 1));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "cancel_drain",
            "discard",
        ]
    );
}

#[test]
fn cancel_during_checkpoint_verify_failure_reports_cancelled() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Err("checkpoint failed".into()));
        state.cancel_on_event = Some(("verify".into(), 2));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "cancel_drain",
            "discard",
        ]
    );
}

#[test]
fn cancel_after_zero_in_flight_progress_aborts_before_checkpoint() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
    }
    let cancel = fixture.cancel.clone();
    let mut progress = Vec::new();
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |step| {
            if matches!(step, InstallProgress::Draining { in_flight: 0 }) {
                cancel.store(true, Ordering::Release);
            }
            progress.push(step);
        },
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        progress,
        vec![
            InstallProgress::Verifying,
            InstallProgress::Draining { in_flight: 0 },
        ]
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "cancel_drain",
            "discard",
        ]
    );
}

#[test]
fn cancel_after_instance_lookup_never_begins_drain() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.cancel_on_instance = Some(1);
    }
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(outcome, InstallOutcome::Cancelled { package });
    assert_eq!(fixture.events(), vec!["verify"]);
    let state = fixture.state.borrow();
    assert!(state.cancel_leases.is_empty());
    assert!(state.discarded.is_empty());
    assert!(state.stop_leases.is_empty());
}

#[test]
fn gateway_process_switch_during_begin_drain_without_running_gateway_aborts_early() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.running = false;
        state.verify.push_back(Ok(identity.clone()));
        state.switch_instance_on_event = Some(("begin_drain".into(), 1));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(fixture.events(), vec!["verify", "begin_drain", "discard"]);
    let state = fixture.state.borrow();
    assert_eq!(state.verify_seen.len(), 1);
    assert_eq!(state.restore_calls, 0);
    assert!(state.stop_leases.is_empty());
}

#[test]
fn cancel_after_verifying_progress_never_verifies_package() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    fixture
        .state
        .borrow_mut()
        .verify
        .push_back(Ok(identity.clone()));
    let cancel = fixture.cancel.clone();
    let mut progress = Vec::new();
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |step| {
            if step == InstallProgress::Verifying {
                cancel.store(true, Ordering::Release);
            }
            progress.push(step);
        },
    );
    assert_eq!(outcome, InstallOutcome::Cancelled { package });
    assert_eq!(progress, vec![InstallProgress::Verifying]);
    assert!(fixture.events().is_empty());
    assert!(fixture.state.borrow().discarded.is_empty());
}

#[test]
fn cancel_during_begin_drain_failure_reports_cancelled() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.begin = Some(Err("cannot acquire lease".into()));
        state.cancel_on_event = Some(("begin_drain".into(), 1));
    }
    let package = StagedPackage::new("staged-installer");
    let outcome = run(
        &fixture,
        package.clone(),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(outcome, InstallOutcome::Cancelled { package });
    assert_eq!(fixture.events(), vec!["verify", "begin_drain"]);
    let state = fixture.state.borrow();
    assert!(state.cancel_leases.is_empty());
    assert!(state.discarded.is_empty());
}

#[test]
fn cancel_and_process_switch_during_stop_never_restores_old_service() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
        state.cancel_on_event = Some(("stop".into(), 1));
        state.switch_instance_on_event = Some(("stop".into(), 1));
        state.restore = Err("old service restore failed".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::Cancelled),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "cancel_drain",
            "discard",
        ]
    );
    assert_eq!(fixture.state.borrow().restore_calls, 0);
}

#[test]
fn handoff_failure_after_process_switch_never_restores_old_service() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.verify.push_back(Ok(identity.clone()));
        state.handoff = Err("helper rejected".into());
        state.switch_instance_on_event = Some(("handoff".into(), 1));
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        InstallOutcome::Aborted {
            error: ApplyError::new(ApplyErrorKind::InstanceChanged),
            recovery: Recovery {
                service_restored: true,
                package_cleaned: true,
            },
        }
    );
    assert_eq!(
        fixture.events(),
        vec![
            "verify",
            "begin_drain",
            "in_flight",
            "verify",
            "prepare",
            "stop",
            "verify",
            "handoff",
            "cancel_drain",
            "discard",
        ]
    );
    assert_eq!(fixture.state.borrow().restore_calls, 0);
}

#[test]
fn debug_output_redacts_package_and_handle_tokens() {
    let package = StagedPackage::new("C:/private/staged-installer.exe");
    let lease = DrainLease::new("lease-secret-token");
    let ticket = HelperTicket::new("ticket-secret-token");
    for rendered in [
        format!("{package:?}"),
        format!("{lease:?}"),
        format!("{ticket:?}"),
    ] {
        assert!(!rendered.contains("private"));
        assert!(!rendered.contains("staged-installer"));
        assert!(!rendered.contains("secret"));
    }
}

#[test]
fn public_identifiers_expose_expected_labels_and_raw_values() {
    assert_eq!(Channel::Stable.as_str(), "stable");
    assert_eq!(Channel::Preview.as_str(), "preview");
    assert_eq!(PackageKind::Installer.as_str(), "installer");
    assert_eq!(PackageKind::Portable.as_str(), "portable");
    assert_eq!(InstanceId::new("instance-a").raw(), "instance-a");
    assert_eq!(DrainLease::new("lease-1").raw(), "lease-1");
    assert_eq!(HelperTicket::new("ticket-1").raw(), "ticket-1");
}

#[test]
fn handoff_failure_with_both_recovery_failures_keeps_both_false() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.handoff = Err("helper rejected".into());
        state.restore = Err("restore failed".into());
        state.discard = Err("cleanup failed".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    match &outcome {
        InstallOutcome::Aborted { error, recovery } => {
            assert_eq!(error.kind(), ApplyErrorKind::HandoffFailed);
            assert!(!recovery.service_restored);
            assert!(!recovery.package_cleaned);
            assert_eq!(recovery.status(), RecoveryStatus::RollbackFailed);
        }
        other => panic!("期望双重恢复失败，实际为 {other:?}"),
    }
}

#[test]
fn cancel_after_stop_with_restore_failure_reports_rollback_failed() {
    let fixture = Fixture::new();
    let identity = installed_identity();
    {
        let mut state = fixture.state.borrow_mut();
        state.verify.push_back(Ok(identity.clone()));
        state.in_flight.push_back(Ok(0));
        state.cancel_on_event = Some(("stop".into(), 1));
        state.restore = Err("restore failed".into());
    }
    let outcome = run(
        &fixture,
        StagedPackage::new("staged-installer"),
        UserChoice::Confirm { identity },
        Duration::from_secs(10),
        &mut |_| {},
    );
    match &outcome {
        InstallOutcome::Aborted { error, recovery } => {
            assert_eq!(error.kind(), ApplyErrorKind::Cancelled);
            assert!(!recovery.service_restored);
            assert!(recovery.package_cleaned);
            assert_eq!(recovery.status(), RecoveryStatus::RollbackFailed);
        }
        other => panic!("期望回滚失败，实际为 {other:?}"),
    }
}
