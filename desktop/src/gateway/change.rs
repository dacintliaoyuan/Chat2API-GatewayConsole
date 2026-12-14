//! A separate login service never publishes a candidate into the live proxy.
use super::*;
use crate::account::{self, Credentials};
use std::{
    fs,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use um_gateway::{
    config::{GatewayConfig, Role},
    login::{
        CredentialProbe, CredentialSink, HttpCredentialProbe, LoginBrowserFactory, LoginService,
        SystemBrowserFactory,
    },
};

struct PrivateSink;
impl CredentialSink for PrivateSink {
    fn publish_credential(&self, _: &str, _: Option<&str>) {}
}

pub(crate) struct Candidate {
    root: tempfile::TempDir,
    paths: InstancePaths,
    saved: Option<Credentials>,
    account: String,
    base: String,
}
impl Candidate {
    pub(crate) fn account(&self) -> &str {
        &self.account
    }

    pub(crate) fn verify(
        live: &InstancePaths,
        pair: Credentials,
        remember: bool,
        cancel: &AtomicBool,
        progress: impl FnMut(&str),
    ) -> Result<Self, String> {
        Self::verify_with(
            live,
            pair,
            remember,
            cancel,
            progress,
            UPSTREAM_BASE_URL,
            Arc::new(SystemBrowserFactory),
        )
    }
    fn verify_with(
        live: &InstancePaths,
        pair: Credentials,
        remember: bool,
        cancel: &AtomicBool,
        mut progress: impl FnMut(&str),
        base: &str,
        factory: Arc<dyn LoginBrowserFactory>,
    ) -> Result<Self, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("已取消更换账号".into());
        }
        let root = tempfile::Builder::new()
            .prefix("change-")
            .tempdir_in(&live.instance_dir)
            .map_err(|e| format!("创建隔离目录失败：{e}"))?;
        let paths = InstancePaths::under(root.path());
        paths.ensure_dirs()?;
        let cfg = GatewayConfig {
            role: Role::Local,
            desktop_instance: true,
            candidate: true,
            upstream_base_url: base.into(),
            token_file: Some(paths.token.clone()),
            profile_dir: Some(paths.profile_dir.clone()),
            login_display_file: Some(root.path().join("display")),
            auth_state_file: Some(paths.auth_state.clone()),
            login_history_file: Some(paths.login_history.clone()),
            ..Default::default()
        };
        #[cfg(test)]
        let cfg = {
            let mut cfg = cfg;
            cfg.login_timeout = Duration::from_secs(5);
            cfg.login_stage_settle_timeout = Duration::ZERO;
            cfg.login_click_observe_timeout = Duration::from_millis(8);
            cfg.login_poll_interval = Duration::from_millis(4);
            cfg
        };
        let probe = HttpCredentialProbe::from_config(&cfg).map_err(|_| "无法初始化身份核验")?;
        let service =
            LoginService::from_gateway(&cfg, factory, Arc::new(probe), Arc::new(PrivateSink));
        service.verify_desktop_candidate(
            pair.account.clone(),
            pair.password.clone(),
            cancel,
            &mut progress,
        )?;
        let document = service.saved_token().ok_or("新账号没有可用的登录态")?;
        if let Some(previous) =
            um_gateway::login::TokenStoreSeam::new(live.token.clone(), base).load()
        {
            if previous.token == document.token {
                return Err("仍是原账号会话，未更换账号".into());
            }
        }
        if document.token.is_empty() || document.api_key.is_some() {
            return Err("新会话身份不可确认".into());
        }
        progress("正在核对新会话的账号身份");
        verify_identity(
            base,
            &pair.account,
            &document.token,
            Duration::from_secs(10),
        )?;
        if cancel.load(Ordering::Acquire) {
            return Err("已取消更换账号".into());
        }
        if remember {
            account::save_to(&account::credentials_path(root.path()), &pair)?;
        }
        Ok(Self {
            root,
            paths,
            account: pair.account.clone(),
            base: base.to_owned(),
            saved: remember.then_some(pair),
        })
    }

    /// A user choice and the following drain can outlive a verified session.
    /// Keep both requests inside the eight-second lease, before stopping A.
    pub(crate) fn confirm_after_wait(&self) -> Result<(), String> {
        let doc =
            um_gateway::login::TokenStoreSeam::new(self.paths.token.clone(), self.base.clone())
                .load()
                .filter(|doc| !doc.token.is_empty() && doc.api_key.is_none())
                .ok_or("新登录态已不可用，已保留原账号")?;
        let cfg = GatewayConfig {
            role: Role::Local,
            desktop_instance: true,
            candidate: true,
            upstream_base_url: self.base.clone(),
            ..Default::default()
        };
        let probe = HttpCredentialProbe::from_config(&cfg).map_err(|_| "无法初始化身份核验")?;
        let budget = Duration::from_secs(3);
        match probe.classify_with_budget(&doc.token, budget).verdict {
            "valid" => verify_identity(&self.base, &self.account, &doc.token, budget),
            "rejected" | "needs_login" => Err("等待期间新账号已失效，已保留原账号".into()),
            _ => Err("无法复核新账号的模型权限，已保留原账号".into()),
        }
    }
}

fn verify_identity(
    base: &str,
    expected: &str,
    token: &str,
    timeout: Duration,
) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(timeout)
        .build();
    let response = agent
        .get(&format!("{}/api/v1/auths/", base.trim_end_matches('/')))
        .set("Authorization", &format!("Bearer {}", token))
        .call()
        .map_err(|_| "无法核对新会话身份，原账号未变")?;
    if response.status() != 200 {
        return Err("身份接口未返回有效结果".into());
    }
    let user: serde_json::Value = response
        .into_json()
        .map_err(|_| "身份信息不可读，原账号未变")?;
    check_identity(expected, &user)
}

fn check_identity(expected: &str, user: &serde_json::Value) -> Result<(), String> {
    let account = expected.trim();
    let email = user["email"].as_str().unwrap_or_default();
    let username = user["username"].as_str().unwrap_or_default();
    let short = account.split_once('@').map_or(account, |(name, _)| name);
    // If both UM identifiers are present they must agree. A matching name
    // must not override an address for a different UM account (or vice versa).
    let name_matches =
        username.eq_ignore_ascii_case(short) || username.eq_ignore_ascii_case(account);
    let email_matches = if account.contains('@') {
        account.eq_ignore_ascii_case(email)
    } else {
        email.split_once('@').is_some_and(|(name, domain)| {
            name.eq_ignore_ascii_case(account) && domain.eq_ignore_ascii_case("um.edu.mo")
        })
    };
    let matches = (username.is_empty() || name_matches)
        && (email.is_empty() || email_matches)
        && (email_matches || (!account.contains('@') && name_matches));
    if matches && !short.is_empty() {
        Ok(())
    } else {
        Err("新会话与输入账号不匹配或身份未知，已保留原账号".into())
    }
}

/// The supervisor must have observed process exit before moving session files.
/// Reverse moves in the opposite order on any installation or startup failure.
struct Exchange {
    moves: Vec<(PathBuf, PathBuf)>,
}
impl Exchange {
    fn relocate(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        fs::rename(from, to).map_err(|e| format!("移动会话资料失败：{e}"))?;
        self.moves.push((from.to_owned(), to.to_owned()));
        Ok(())
    }
    fn install(&mut self, live: &InstancePaths, candidate: &Candidate) -> Result<(), String> {
        let backup = candidate.root.path().join("previous");
        fs::create_dir(&backup).map_err(|e| format!("无法暂存旧会话：{e}"))?;
        for (i, path) in [
            live.token.clone(),
            live.profile_dir.clone(),
            account::credentials_path(&live.app_data),
            live.auth_state.clone(),
            live.instance_dir.join("signed-out"),
        ]
        .iter()
        .enumerate()
        {
            if path
                .try_exists()
                .map_err(|e| format!("无法读取会话目录：{e}"))?
            {
                self.relocate(path, &backup.join(i.to_string()))?;
            }
        }
        self.relocate(&candidate.paths.token, &live.token)?;
        self.relocate(&candidate.paths.profile_dir, &live.profile_dir)?;
        if candidate.saved.is_some() {
            self.relocate(
                &account::credentials_path(candidate.root.path()),
                &account::credentials_path(&live.app_data),
            )?;
        }
        Ok(())
    }
    fn rollback(&mut self) -> Result<(), String> {
        while let Some((from, to)) = self.moves.pop() {
            fs::rename(to, from).map_err(|e| format!("恢复原会话失败，已保留恢复目录：{e}"))?;
        }
        Ok(())
    }
}

impl GatewaySupervisor {
    pub(crate) fn install_candidate(
        &mut self,
        candidate: Candidate,
    ) -> Result<(Option<Credentials>, Result<(), String>), String> {
        if self.child.is_some() || self.state != GatewayState::Stopped {
            return Err("未确认原网关已停止".into());
        }
        let old = self.credentials.clone();
        let mut tx = Exchange { moves: vec![] };
        let mut attempted_start = false;
        let result = tx.install(&self.paths, &candidate).and_then(|_| {
            attempted_start = true;
            self.set_credentials(candidate.saved.clone());
            let next = self.start_or_attach();
            if matches!(
                next.state,
                GatewayState::Running {
                    ownership: Ownership::Managed
                }
            ) {
                Ok(())
            } else {
                Err(format!("新账号网关未能就绪：{}", next.state.detail()))
            }
        });
        if let Err(reason) = result {
            if self.child.is_some()
                && self.stop(StopReason::CredentialsChanged).state != GatewayState::Stopped
            {
                let _preserved = candidate.root.keep();
                return Err("无法确认新网关停止，已保留原账号恢复资料".into());
            }
            self.set_credentials(old);
            // A failed replacement process may already have written a status
            // file. Move it away before restoring the original on Windows.
            if attempted_start && self.paths.auth_state.try_exists().unwrap_or(true) {
                if let Err(e) = fs::rename(
                    &self.paths.auth_state,
                    candidate.root.path().join("failed-auth-state"),
                ) {
                    let _preserved = candidate.root.keep();
                    return Err(format!(
                        "恢复原状态文件前无法隔离新状态，已保留恢复资料：{e}"
                    ));
                }
            }
            if let Err(error) = tx.rollback() {
                let _preserved = candidate.root.keep();
                return Err(error);
            }
            let restored = self.start_or_attach();
            return Err(format!(
                "{reason}，已还原原账号资料，网关{}",
                restored.state.value()
            ));
        }
        let cleanup = candidate
            .root
            .close()
            .map_err(|e| format!("新账号已生效，但旧会话清理失败：{e}"));
        Ok((candidate.saved, cleanup))
    }
}
#[cfg(test)]
#[path = "../../tests/common/login_fixture.rs"]
mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn cancelled_candidate_leaves_no_workspace_or_login() {
        let dir = tempfile::tempdir().unwrap();
        let live = InstancePaths::under(dir.path());
        live.ensure_dirs().unwrap();
        fs::write(&live.token, "original").unwrap();
        let edge = Arc::new(fixture::Edge::default());
        let pair = Credentials {
            account: fixture::ACCOUNT.into(),
            password: fixture::PASSWORD.into(),
        };
        let cancel = AtomicBool::new(false);
        let stub = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", stub.local_addr().unwrap());
        let result = Candidate::verify_with(
            &live,
            pair,
            true,
            &cancel,
            |_| cancel.store(true, Ordering::Release),
            &base,
            Arc::new(fixture::Factory(edge)),
        );
        assert!(result.err().unwrap().contains("取消"));
        assert_eq!(fs::read_to_string(&live.token).unwrap(), "original");
        assert!(!fs::read_dir(live.instance_dir)
            .unwrap()
            .flatten()
            .any(|v| v.file_name().to_string_lossy().starts_with("change-")));
    }
    #[test]
    fn candidate_probe_must_verify_identity_before_replacing_session() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        for (accepted, revoked) in [(false, false), (true, false), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let live = InstancePaths::under(dir.path());
            live.ensure_dirs().unwrap();
            fs::write(&live.token, r#"{"token":"old","api_key":"old-key"}"#).unwrap();
            fs::write(live.profile_dir.join("cookie"), "old").unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let mut routes = vec!["/api/models", "/api/v1/auths/"];
                if accepted {
                    routes.push("/api/models");
                    if !revoked {
                        routes.push("/api/v1/auths/");
                    }
                }
                for (index, path) in routes.into_iter().enumerate() {
                    let (mut conn, _) = listener.accept().unwrap();
                    let mut bytes = Vec::new();
                    conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                    while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 8192 {
                        let mut byte = [0u8];
                        conn.read_exact(&mut byte).unwrap();
                        bytes.push(byte[0]);
                    }
                    let request = String::from_utf8_lossy(&bytes);
                    assert!(request.starts_with(&format!("GET {path} ")));
                    assert!(request
                        .to_ascii_lowercase()
                        .contains("authorization: bearer fixture-session"));
                    if revoked && index == 2 {
                        write!(conn, "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                        continue;
                    }
                    let body = if path == "/api/models" {
                        r#"{"data":[]}"#
                    } else if accepted {
                        r#"{"email":"student@um.edu.mo"}"#
                    } else {
                        r#"{"email":"other@um.edu.mo"}"#
                    };
                    write!(conn,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                }
            });
            let edge = Arc::new(fixture::Edge::default());
            edge.allow_session.store(true, Ordering::SeqCst);
            let pair = Credentials {
                account: fixture::ACCOUNT.into(),
                password: fixture::PASSWORD.into(),
            };
            let candidate = Candidate::verify_with(
                &live,
                pair,
                false,
                &AtomicBool::new(false),
                |_| {},
                &base,
                Arc::new(fixture::Factory(edge)),
            );
            assert!(fs::read_to_string(&live.token).unwrap().contains("old-key"));
            assert!(live.profile_dir.join("cookie").exists());
            let candidate_error = candidate.as_ref().err().cloned().unwrap_or_default();
            if revoked {
                let c = candidate.unwrap();
                assert!(c.confirm_after_wait().unwrap_err().contains("失效"));
                assert!(fs::read_to_string(&live.token).unwrap().contains("old-key"));
                assert!(live.profile_dir.join("cookie").exists());
            } else if accepted {
                let c = candidate.unwrap();
                c.confirm_after_wait().expect("等待后身份及权限均有效");
                let mut tx = Exchange { moves: vec![] };
                tx.install(&live, &c).unwrap();
                drop(c);
                let saved = um_gateway::login::TokenStoreSeam::new(live.token.clone(), base)
                    .load()
                    .unwrap();
                assert_eq!(saved.token, fixture::TOKEN);
                assert!(saved.api_key.is_none() && !live.profile_dir.join("cookie").exists());
            } else {
                assert!(candidate.is_err());
            }
            if !accepted {
                assert!(candidate_error.contains("不匹配"), "{candidate_error}");
            }
            server.join().unwrap();
            assert!(!fs::read_dir(live.instance_dir)
                .unwrap()
                .flatten()
                .any(|v| v.file_name().to_string_lossy().starts_with("change-")));
        }
    }
    #[test]
    fn live_requests_stay_on_a_until_commit_then_restart_uses_only_b() {
        use std::io::{BufRead, BufReader, Write};
        let dir = tempfile::tempdir().unwrap();
        let live = InstancePaths::under(dir.path());
        live.ensure_dirs().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (send, receive) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for route in [
                "/api/config",
                "/api/models",
                "/api/models",
                "/api/config",
                "/api/models",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut seen = String::new();
                let mut lines = BufReader::new(&stream).lines();
                assert!(lines
                    .next()
                    .unwrap()
                    .unwrap()
                    .starts_with(&format!("GET {route} ")));
                for line in lines {
                    let line = line.unwrap();
                    if line.is_empty() {
                        break;
                    }
                    if line.to_ascii_lowercase().starts_with("authorization:") {
                        seen = line;
                    }
                }
                let owner = if seen.ends_with("Bearer key-a") {
                    "alpha"
                } else if seen.ends_with("Bearer token-b") {
                    "beta"
                } else {
                    "unexpected"
                };
                if route == "/api/models" {
                    send.send(owner).unwrap();
                } else {
                    assert!(seen.is_empty());
                }
                let body = r#"{"data":[{"id":"fixture","name":"fixture"}]}"#;
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        ensure_control_token(&live.control_token).unwrap();
        let boot = || {
            um_gateway::GatewayServer::start(GatewayConfig {
                control_token_file: Some(live.control_token.clone()),
                role: Role::Local,
                desktop_instance: true,
                candidate: true,
                upstream_base_url: base.clone(),
                token_file: Some(live.token.clone()),
                profile_dir: Some(live.profile_dir.clone()),
                login_history_file: Some(live.login_history.clone()),
                auth_state_file: Some(live.auth_state.clone()),
                auth_watch_interval: Some(Duration::from_secs(300)),
                ..Default::default()
            })
            .unwrap()
        };
        let request = |server: &um_gateway::ServerHandle| {
            ureq::get(&format!("http://{}/v1/models", server.addr()))
                .timeout(Duration::from_secs(4))
                .set("X-Chat2Api-Models", "raw-fresh")
                .call()
                .unwrap();
            receive.recv_timeout(Duration::from_secs(2)).unwrap()
        };
        let store = um_gateway::login::TokenStoreSeam::new(live.token.clone(), base.clone());
        store.save("token-a", Some("key-a")).unwrap();
        let a = boot();
        assert_eq!(request(&a), "alpha");
        let root = tempfile::tempdir_in(&live.instance_dir).unwrap();
        let paths = InstancePaths::under(root.path());
        paths.ensure_dirs().unwrap();
        um_gateway::login::TokenStoreSeam::new(paths.token.clone(), base.clone())
            .save("token-b", None)
            .unwrap();
        let next = Candidate {
            root,
            paths,
            saved: None,
            account: "beta".into(),
            base: base.clone(),
        };
        assert_eq!(request(&a), "alpha");
        drop(a);
        Exchange { moves: vec![] }.install(&live, &next).unwrap();
        drop(next);
        let b = boot();
        assert_eq!(request(&b), "beta");
        server.join().unwrap();
    }

    #[test]
    fn timeout_does_not_change_active_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let live = InstancePaths::under(dir.path());
        live.ensure_dirs().unwrap();
        let original = Credentials {
            account: "alpha".into(),
            password: "existing-fixture".into(),
        };
        let file = account::credentials_path(&live.app_data);
        account::save_to(&file, &original).unwrap();
        let pair = Credentials {
            account: fixture::ACCOUNT.into(),
            password: fixture::PASSWORD.into(),
        };
        let stub = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let error = Candidate::verify_with(
            &live,
            pair,
            true,
            &AtomicBool::new(false),
            |_| {},
            &format!("http://{}", stub.local_addr().unwrap()),
            Arc::new(fixture::Factory(Arc::new(fixture::Edge::default()))),
        )
        .err()
        .unwrap();
        assert!(error.contains("超时"), "{error}");
        assert_eq!(
            account::load_from(&file),
            account::LoadOutcome::Loaded(original)
        );
        assert!(!fs::read_dir(live.instance_dir)
            .unwrap()
            .flatten()
            .any(|v| v.file_name().to_string_lossy().starts_with("change-")));
    }

    #[test]
    fn failed_install_restores_a_token_password_and_profile() {
        let dir = tempfile::tempdir().unwrap();
        let live = InstancePaths::under(dir.path());
        live.ensure_dirs().unwrap();
        let password = account::credentials_path(dir.path());
        for p in [&live.token, &password, &live.profile_dir.join("cookie")] {
            fs::write(p, "A").unwrap();
        }
        let root = tempfile::tempdir_in(&live.instance_dir).unwrap();
        let paths = InstancePaths::under(root.path());
        paths.ensure_dirs().unwrap();
        fs::write(&paths.token, "B").unwrap();
        let candidate = Candidate {
            root,
            paths,
            account: "beta".into(),
            base: String::new(),
            saved: Some(Credentials {
                account: "beta".into(),
                password: "test-only".into(),
            }),
        };
        let mut tx = Exchange { moves: vec![] };
        assert!(
            tx.install(&live, &candidate).is_err(),
            "未成功保存新密码，必须回滚"
        );
        tx.rollback().unwrap();
        for p in [&live.token, &password, &live.profile_dir.join("cookie")] {
            assert_eq!(fs::read_to_string(p).unwrap(), "A");
        }
        assert_eq!(fs::read_to_string(&candidate.paths.token).unwrap(), "B");
    }
    #[test]
    fn session_identity_must_match_the_supplied_account() {
        for user in [
            json!({}),
            json!({"email":"alpha@um.edu.mo"}),
            json!({"email":"beta@other.example"}),
            json!({"username":"alpha","email":"beta@um.edu.mo"}),
            json!({"username":"beta","email":"alpha@um.edu.mo"}),
        ] {
            assert!(check_identity("beta", &user).is_err());
        }
        assert!(check_identity("beta", &json!({"email":"BETA@um.edu.mo"})).is_ok());
        assert!(check_identity(
            "beta@um.edu.mo",
            &json!({"email":"beta@um.edu.mo","username":"alpha"})
        )
        .is_err());
        assert!(check_identity(
            "beta@um.edu.mo",
            &json!({"email":"alpha@um.edu.mo","username":"beta"})
        )
        .is_err());
    }
}
