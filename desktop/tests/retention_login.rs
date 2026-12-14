//! 登录轮次的保留期限由桌面版管理。非桌面网关继续使用原轮换规则。
use um_gateway::login::history::{read_records, LoginHistory};
use um_gateway::{GatewayConfig, GatewayServer, Role};

const START: f64 = 1_700_000_000.0;

#[test]
fn desktop_gateway_does_not_apply_the_server_seven_day_limit_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let p = um_desktop::gateway::InstancePaths::under(dir.path());
    p.ensure_dirs().unwrap();
    let history = LoginHistory::open_at(Some(p.login_history.clone()), START);
    history.begin_at(1, None, false, START);
    history.finish_at(1, "success", None, None, None, START + 1.);
    drop(history);
    assert_eq!(read_records(&p.login_history).unwrap().len(), 1);
    let upstream = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    um_desktop::gateway::ensure_control_token(&p.control_token).unwrap();
    let gateway = GatewayServer::start(GatewayConfig {
        control_token_file: Some(p.control_token.clone()),
        candidate: true,
        desktop_instance: true,
        role: Role::Local,
        browser_disabled: true,
        auth_watch_interval: None,
        upstream_base_url: format!("http://{upstream}"),
        profile_dir: Some(p.profile_dir.clone()),
        token_file: Some(p.token.clone()),
        auth_state_file: Some(p.auth_state.clone()),
        login_history_file: Some(p.login_history.clone()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(read_records(&p.login_history).unwrap().len(), 1);
    drop(gateway);
}

#[test]
fn normal_gateway_keeps_its_limits_without_creating_desktop_lock_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("login-history.jsonl");
    let history = LoginHistory::open_at(Some(path.clone()), START);
    history.begin_at(1, None, false, START);
    history.finish_at(1, "success", None, None, None, START + 1.);
    assert!(!dir
        .path()
        .join("login-history.jsonl.retention.lock")
        .exists());
    history.prune_at(START + 10. * 86400.);
    assert!(read_records(&path).unwrap().is_empty());
}
