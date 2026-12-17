use um_desktop::account::{
    account_view, apply_account, clear, credentials_path, first_login, first_login_needed,
    intro_visible, load_from, manual_reason_label, save_to, tray_tooltip, AccountForm,
    AccountSurface, AuthAdmin, AuthRead, AuthState, AuthStatus, Credentials, FormError,
    HttpAuthAdmin, LoadOutcome, PasswordInput, VerifyReport, VerifyVerdict,
};
#[cfg(windows)]
use um_desktop::account::{
    sync_verified_login_credentials, LoginCredentialAdmin, LoginCredentialCommit,
    LoginCredentialLease, LoginCredentialSyncError,
};
use um_desktop::gateway::ControlToken;
use um_desktop::overview::Tone;

mod common;
use common::TempDir;

#[test]
fn missing_credentials_file_is_a_legal_first_open_state() {
    let dir = TempDir::new("account-missing");
    let path = dir.path().join("credentials.json");
    assert_eq!(load_from(&path), LoadOutcome::Missing);
}

#[test]
fn a_corrupt_credentials_file_is_unusable_not_an_empty_account() {
    let dir = TempDir::new("account-corrupt");
    let path = dir.path().join("credentials.json");
    std::fs::write(&path, "{not json").unwrap();
    match load_from(&path) {
        LoadOutcome::Unusable(reason) => {
            assert!(reason.contains("JSON"), "{reason}");
            #[cfg(windows)]
            {
                assert!(reason.contains("重新登录"), "{reason}");
                assert_eq!(reason, "凭据文件不是有效 JSON，请重新登录");
                assert!(!reason.contains("{not json"), "{reason}");
            }
        }
        other => panic!("a corrupt file must be unusable, got {other:?}"),
    }
}

#[cfg(windows)]
#[test]
fn unreadable_credentials_and_invalid_json_have_distinct_safe_messages() {
    let dir = TempDir::new("account-read-failure");
    let path = dir.path().join("credentials.json");
    std::fs::create_dir(&path).unwrap();
    assert_safe_credential_error(
        &path,
        &["account-read-failure", "credentials.json"],
        "读取凭据文件失败，请检查访问权限后重新登录",
    );
    assert!(path.is_dir());
}

#[test]
fn half_credentials_are_unusable_instead_of_configured() {
    let dir = TempDir::new("account-half");
    let path = dir.path().join("credentials.json");
    for body in [
        r#"{"version":1,"account":"someone@um.edu.mo","password":""}"#,
        r#"{"version":1,"account":"","password":"secret"}"#,
        r#"{"version":1,"account":"someone@um.edu.mo"}"#,
        r#"{"version":2,"account":"someone@um.edu.mo","password":"secret"}"#,
        r#"{"version":1,"account":42,"password":"secret"}"#,
    ] {
        std::fs::write(&path, body).unwrap();
        match load_from(&path) {
            LoadOutcome::Unusable(reason) => assert!(!reason.is_empty(), "{body}"),
            other => panic!("{body} must be unusable, got {other:?}"),
        }
    }
}

#[cfg(not(windows))]
#[test]
fn saving_credentials_writes_plaintext_version_1_and_round_trips() {
    let dir = TempDir::new("account-save");
    let path = credentials_path(dir.path());
    let credentials = Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "p@ss word".to_string(),
    };
    save_to(&path, &credentials).expect("save credentials");
    let raw = std::fs::read_to_string(&path).expect("read credentials");
    let body: serde_json::Value = serde_json::from_str(&raw).expect("credentials json");
    assert_eq!(body["version"], 1);
    assert_eq!(body["account"], "someone@um.edu.mo");
    assert_eq!(body["password"], "p@ss word");
    assert_eq!(load_from(&path), LoadOutcome::Loaded(credentials));

    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["credentials.json"],
        "no temp file may survive the save"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    #[cfg(windows)]
    {
        let (aces, only_current_user) = common::acl_ace_count(&path);
        assert!(aces >= 1);
        assert!(only_current_user, "credentials must be current-user only");
    }
}

#[cfg(windows)]
struct RejectingCredentialAdmin {
    error: LoginCredentialSyncError,
}

#[cfg(windows)]
impl LoginCredentialAdmin for RejectingCredentialAdmin {
    fn prepare_login_credentials(
        &self,
        _: &str,
        _: &ControlToken,
        round: u64,
        remember: bool,
    ) -> Result<LoginCredentialLease, LoginCredentialSyncError> {
        Ok(LoginCredentialLease {
            round,
            remember,
            sync_token: "fixture-sync-token".to_string(),
        })
    }

    fn commit_login_credentials(
        &self,
        _: &str,
        _: &ControlToken,
        _: &LoginCredentialLease,
        _: Option<&Credentials>,
    ) -> Result<LoginCredentialCommit, LoginCredentialSyncError> {
        Err(self.error.clone())
    }
}

#[cfg(windows)]
fn assert_unusable_without_leaking(path: &std::path::Path, forbidden: &[&str]) {
    assert_safe_credential_error(path, forbidden, "已保存的凭据不可用，请重新登录");
}

#[cfg(windows)]
fn assert_safe_credential_error(path: &std::path::Path, forbidden: &[&str], expected: &str) {
    match load_from(path) {
        LoadOutcome::Unusable(reason) => {
            assert!(reason.contains("重新登录"), "{reason}");
            assert_eq!(reason, expected);
            for value in forbidden {
                assert!(!reason.contains(value), "reason leaked {value:?}: {reason}");
            }
        }
        other => panic!("expected unusable credentials, got {other:?}"),
    }
}

#[cfg(windows)]
#[test]
fn windows_dpapi_credentials_round_trip_without_plaintext() {
    let dir = TempDir::new("account-dpapi-roundtrip");
    let path = credentials_path(dir.path());
    let credentials = Credentials {
        account: "fixture-account@example.invalid".to_string(),
        password: "fixture-password-value".to_string(),
    };
    save_to(&path, &credentials).expect("save protected credentials");
    let raw = std::fs::read_to_string(&path).expect("read protected credentials");
    let body: serde_json::Value = serde_json::from_str(&raw).expect("protected wrapper json");
    assert_eq!(body["format"], "windows-dpapi-current-user");
    assert_eq!(body["version"], 1);
    let ciphertext = body["ciphertext"].as_str().expect("ciphertext string");
    assert!(!ciphertext.is_empty());
    assert!(body.get("account").is_none());
    assert!(body.get("password").is_none());
    assert!(!raw.contains(&credentials.account), "{raw}");
    assert!(!raw.contains(&credentials.password), "{raw}");
    assert_eq!(load_from(&path), LoadOutcome::Loaded(credentials));

    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["credentials.json"],
        "no temp file may survive the save"
    );
    let (aces, only_current_user) = common::acl_ace_count(&path);
    assert!(aces >= 1);
    assert!(only_current_user, "credentials must be current-user only");
}

#[cfg(windows)]
#[test]
fn windows_dpapi_rejects_plaintext_unknown_truncated_and_tampered_files_without_leaking() {
    let dir = TempDir::new("account-dpapi-invalid");
    let path = credentials_path(dir.path());
    let credentials = Credentials {
        account: "fixture-account@example.invalid".to_string(),
        password: "fixture-password-value".to_string(),
    };
    save_to(&path, &credentials).unwrap();
    let protected = std::fs::read_to_string(&path).unwrap();
    let body: serde_json::Value = serde_json::from_str(&protected).unwrap();
    let ciphertext = body["ciphertext"].as_str().unwrap_or_default().to_string();
    let path_text = path.to_string_lossy().into_owned();
    let forbidden = [
        credentials.account.as_str(),
        credentials.password.as_str(),
        ciphertext.as_str(),
        path_text.as_str(),
    ];

    let plaintext = serde_json::json!({
        "version": 1,
        "account": credentials.account,
        "password": credentials.password,
    })
    .to_string();
    std::fs::write(&path, plaintext).unwrap();
    assert_unusable_without_leaking(&path, &forbidden);

    let unknown_format = serde_json::json!({
        "format": "unknown-format",
        "version": 1,
        "ciphertext": ciphertext,
    })
    .to_string();
    std::fs::write(&path, unknown_format).unwrap();
    assert_unusable_without_leaking(&path, &forbidden);

    let unknown_version = serde_json::json!({
        "format": "windows-dpapi-current-user",
        "version": 2,
        "ciphertext": ciphertext,
    })
    .to_string();
    std::fs::write(&path, unknown_version).unwrap();
    assert_unusable_without_leaking(&path, &forbidden);

    std::fs::write(&path, &protected.as_bytes()[..protected.len() / 2]).unwrap();
    assert_safe_credential_error(&path, &forbidden, "凭据文件不是有效 JSON，请重新登录");

    let truncated_ciphertext = &ciphertext[..ciphertext.len().saturating_sub(2)];
    let truncated_ciphertext_file = serde_json::json!({
        "format": "windows-dpapi-current-user",
        "version": 1,
        "ciphertext": truncated_ciphertext,
    })
    .to_string();
    std::fs::write(&path, truncated_ciphertext_file).unwrap();
    assert_unusable_without_leaking(&path, &forbidden);

    let tampered_ciphertext = if ciphertext.is_empty() {
        "00".to_string()
    } else {
        let mut tampered_bytes = ciphertext.clone().into_bytes();
        tampered_bytes[0] = if tampered_bytes[0] == b'0' {
            b'1'
        } else {
            b'0'
        };
        String::from_utf8(tampered_bytes).unwrap()
    };
    let tampered_file = serde_json::json!({
        "format": "windows-dpapi-current-user",
        "version": 1,
        "ciphertext": tampered_ciphertext,
    })
    .to_string();
    std::fs::write(&path, tampered_file).unwrap();
    let tampered_forbidden = [
        credentials.account.as_str(),
        credentials.password.as_str(),
        tampered_ciphertext.as_str(),
        ciphertext.as_str(),
        path_text.as_str(),
    ];
    assert_unusable_without_leaking(&path, &tampered_forbidden);
}

#[cfg(windows)]
#[test]
fn windows_dpapi_snapshot_rollback_restores_protected_file() {
    let dir = TempDir::new("account-dpapi-rollback");
    let path = credentials_path(dir.path());
    let original = Credentials {
        account: "fixture-original@example.invalid".to_string(),
        password: "fixture-original-password".to_string(),
    };
    save_to(&path, &original).unwrap();
    let snapshot = std::fs::read(&path).unwrap();
    let snapshot_text = String::from_utf8(snapshot.clone()).unwrap();
    assert!(
        !snapshot_text.contains(&original.account),
        "{snapshot_text}"
    );
    assert!(
        !snapshot_text.contains(&original.password),
        "{snapshot_text}"
    );
    let next = Credentials {
        account: "fixture-next@example.invalid".to_string(),
        password: "fixture-next-password".to_string(),
    };
    let token = ControlToken::parse(&"ab".repeat(32)).unwrap();
    let admin = RejectingCredentialAdmin {
        error: LoginCredentialSyncError::RoundChanged {
            detail: "fixture round changed".to_string(),
            disk_restored: false,
        },
    };
    let error = sync_verified_login_credentials(
        &admin,
        "http://fixture.invalid",
        &token,
        7,
        &path,
        Some(&next),
    )
    .unwrap_err();
    match error {
        LoginCredentialSyncError::RoundChanged { disk_restored, .. } => {
            assert!(disk_restored, "snapshot rollback must succeed");
        }
        other => panic!("expected round changed, got {other:?}"),
    }
    assert_eq!(std::fs::read(&path).unwrap(), snapshot);
    assert_eq!(load_from(&path), LoadOutcome::Loaded(original));
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["credentials.json"],
        "no temp file may survive the rollback"
    );
    let (aces, only_current_user) = common::acl_ace_count(&path);
    assert!(aces >= 1);
    assert!(
        only_current_user,
        "restored credentials must be current-user only"
    );
}

#[cfg(windows)]
#[test]
fn windows_dpapi_clear_removes_protected_file() {
    let dir = TempDir::new("account-dpapi-clear");
    let path = credentials_path(dir.path());
    let credentials = Credentials {
        account: "fixture-clear@example.invalid".to_string(),
        password: "fixture-clear-password".to_string(),
    };
    save_to(&path, &credentials).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains(&credentials.account), "{raw}");
    assert!(!raw.contains(&credentials.password), "{raw}");
    assert!(clear(&path).expect("clear protected credentials"));
    assert!(!path.exists());
    assert_eq!(load_from(&path), LoadOutcome::Missing);
    assert!(!clear(&path).expect("clear missing protected credentials"));
}

#[test]
fn saving_empty_fields_is_rejected_and_keeps_the_old_file() {
    let dir = TempDir::new("account-save-invalid");
    let path = credentials_path(dir.path());
    let saved = Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "secret".to_string(),
    };
    save_to(&path, &saved).unwrap();
    for credentials in [
        Credentials {
            account: " ".to_string(),
            password: "secret".to_string(),
        },
        Credentials {
            account: "someone@um.edu.mo".to_string(),
            password: String::new(),
        },
    ] {
        let error = save_to(&path, &credentials).expect_err("empty field must be rejected");
        assert!(!error.is_empty());
        assert!(!error.contains("secret"), "{error}");
    }
    assert_eq!(load_from(&path), LoadOutcome::Loaded(saved));
}

#[test]
fn clearing_removes_the_file_and_is_idempotent() {
    let dir = TempDir::new("account-clear");
    let path = credentials_path(dir.path());
    save_to(
        &path,
        &Credentials {
            account: "someone@um.edu.mo".to_string(),
            password: "secret".to_string(),
        },
    )
    .unwrap();
    assert!(clear(&path).expect("clear credentials"));
    assert!(!path.exists());
    assert_eq!(load_from(&path), LoadOutcome::Missing);
    assert!(!clear(&path).expect("clear missing credentials"));
}

#[test]
fn credentials_debug_never_prints_the_account_or_password() {
    let credentials = Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "super-secret".to_string(),
    };
    let rendered = format!("{credentials:?}");
    assert!(!rendered.contains("someone@um.edu.mo"), "{rendered}");
    assert!(!rendered.contains("super-secret"), "{rendered}");
}

#[test]
fn the_account_form_prefills_the_saved_account_and_masks_the_password() {
    let form = AccountForm::new(Some("someone@um.edu.mo"));
    assert_eq!(form.account(), "someone@um.edu.mo");
    assert_eq!(form.password(), "");
    assert!(!form.password_visible());
    assert_eq!(form.password_input_type(), PasswordInput::Masked);
}

#[test]
fn toggling_the_password_visibility_flips_the_input_type() {
    let mut form = AccountForm::new(None);
    form.set_password("secret");
    form.toggle_password_visible();
    assert!(form.password_visible());
    assert_eq!(form.password_input_type(), PasswordInput::Visible);
    form.toggle_password_visible();
    assert!(!form.password_visible());
    assert_eq!(form.password_input_type(), PasswordInput::Masked);
}

#[test]
fn the_account_form_rejects_empty_fields_and_trims_the_account() {
    let mut form = AccountForm::new(None);
    assert_eq!(form.validate(), Err(FormError::AccountRequired));
    form.set_account("  someone@um.edu.mo  ");
    assert_eq!(form.validate(), Err(FormError::PasswordRequired));
    form.set_password(" secret ");
    let credentials = form.validate().expect("valid form");
    assert_eq!(credentials.account, "someone@um.edu.mo");
    assert_eq!(
        credentials.password, " secret ",
        "password is stored verbatim"
    );
}

#[test]
fn auth_status_parses_the_gateway_states_and_manual_reason() {
    let body: serde_json::Value = serde_json::from_str(
        r#"{
            "state": "failed",
            "label": "登录失败（需人工：duo_prompt_waiting）",
            "error": "manual_takeover_required:duo_prompt_waiting",
            "login": {
                "phase": "manual_takeover",
                "manual_reason": "duo_prompt_waiting",
                "detail": null
            }
        }"#,
    )
    .unwrap();
    let status = AuthStatus::parse(&body).expect("status");
    assert_eq!(status.state, AuthState::Failed);
    assert_eq!(status.phase.as_deref(), Some("manual_takeover"));
    assert_eq!(status.manual_reason.as_deref(), Some("duo_prompt_waiting"));
    assert_eq!(
        status.manual_reason_label().unwrap(),
        "等待本人确认 Duo 推送"
    );

    let valid: serde_json::Value =
        serde_json::from_str(r#"{"state":"valid","label":"认证有效","error":null,"login":null}"#)
            .unwrap();
    let status = AuthStatus::parse(&valid).expect("valid status");
    assert_eq!(status.state, AuthState::Valid);
    assert_eq!(status.manual_reason_label(), None);
}

#[test]
fn auth_status_without_a_state_is_rejected_and_unknown_states_stay_visible() {
    let missing = serde_json::json!({"label": "x"});
    assert!(AuthStatus::parse(&missing).is_err());

    let unknown = serde_json::json!({"state": "something_new", "label": "新状态"});
    let status = AuthStatus::parse(&unknown).expect("unknown state is still a status");
    assert_eq!(status.state, AuthState::Unknown);
    assert_eq!(status.label, "新状态");
}

#[test]
fn first_login_is_requested_only_when_the_gateway_is_not_valid_or_already_logging_in() {
    for (state, expected) in [
        (AuthState::Valid, false),
        (AuthState::LoggingIn, false),
        (AuthState::NeedsLogin, true),
        (AuthState::Failed, true),
        (AuthState::Cancelled, true),
        (AuthState::Unknown, true),
    ] {
        let status = AuthStatus {
            round: None,
            state,
            label: String::new(),
            error: None,
            manual_reason: None,
            phase: None,
            detail: None,
        };
        assert_eq!(first_login_needed(&status), expected, "{state:?}");
    }
}

#[test]
fn manual_reasons_are_explained_without_leaking_sensitive_values() {
    assert!(manual_reason_label("duo_prompt_waiting").contains("Duo"));
    assert!(manual_reason_label("umpass_prefill_missing").contains("UMPASS"));
    assert!(manual_reason_label("umpass_account_mismatch").contains("账号"));
    let other = manual_reason_label("some_future_reason");
    assert!(other.contains("some_future_reason"), "{other}");
    assert!(!other.contains("password"));
}

fn serve_once(
    status: &str,
    body: &str,
) -> (
    std::net::SocketAddr,
    std::sync::mpsc::Receiver<String>,
    std::thread::JoinHandle<()>,
) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::channel;

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake auth server");
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = channel();
    let status = status.to_string();
    let body = body.to_string();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("auth request");
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = stream.read(&mut chunk).expect("read request");
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&buffer);
            if let Some(head_end) = text.find("\r\n\r\n") {
                let head = &text[..head_end];
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("Content-Length:")
                            .or_else(|| line.strip_prefix("content-length:"))
                    })
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if buffer.len() >= head_end + 4 + length {
                    break;
                }
            }
        }
        sender
            .send(String::from_utf8_lossy(&buffer).into_owned())
            .expect("send request");
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .expect("write response");
    });
    (address, receiver, handle)
}

#[test]
fn http_auth_admin_reads_status_with_the_control_token() {
    let (address, request, server) = serve_once(
        "200 OK",
        r#"{"state":"valid","label":"认证有效","error":null,"login":null}"#,
    );
    let admin = HttpAuthAdmin::new();
    let token = ControlToken::parse(&"ab".repeat(32)).unwrap();
    let status = admin
        .read_status(&format!("http://{address}"), &token)
        .expect("status");
    assert_eq!(status.state, AuthState::Valid);
    let request = request.recv().expect("request");
    assert!(
        request.starts_with("GET /admin/auth/status HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains(&format!("X-Admin-Control: {}", token.expose())),
        "{request}"
    );
    server.join().unwrap();
}

#[test]
fn http_auth_admin_posts_one_visible_login() {
    let (address, request, server) = serve_once(
        "202 Accepted",
        r#"{"state":"logging_in","label":"登录中","login":{"phase":"awaiting_umpass"}}"#,
    );
    let admin = HttpAuthAdmin::new();
    let token = ControlToken::parse(&"cd".repeat(32)).unwrap();
    let status = admin
        .start_visible_login(&format!("http://{address}"), &token)
        .expect("visible login");
    assert_eq!(status.state, AuthState::LoggingIn);
    let request = request.recv().expect("request");
    assert!(
        request.starts_with("POST /admin/auth/login HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains(&format!("X-Admin-Control: {}", token.expose())),
        "{request}"
    );
    let body = request.split("\r\n\r\n").nth(1).unwrap_or_default();
    let payload: serde_json::Value = serde_json::from_str(body).expect("login body");
    assert_eq!(payload, serde_json::json!({"visible": true}));
    server.join().unwrap();
}

#[test]
fn http_auth_admin_cancels_the_exact_round() {
    let (address, request, server) =
        serve_once("200 OK", r#"{"cancelled":true,"state":"cancelled"}"#);
    let admin = HttpAuthAdmin::new();
    let token = ControlToken::parse(&"dc".repeat(32)).unwrap();
    admin
        .cancel_round(&format!("http://{address}"), &token, 7)
        .expect("round cancel");
    let request = request.recv().expect("request");
    assert!(
        request.starts_with("POST /admin/auth/cancel HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains(&format!("X-Admin-Control: {}", token.expose())),
        "{request}"
    );
    let body = request.split("\r\n\r\n").nth(1).unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body).expect("cancel body"),
        serde_json::json!({"round": 7})
    );
    server.join().unwrap();
}

#[test]
fn http_auth_admin_never_relays_the_response_body_on_failure() {
    let (address, _request, server) = serve_once(
        "403 Forbidden",
        r#"{"error":"control_denied","password":"super-secret"}"#,
    );
    let admin = HttpAuthAdmin::new();
    let token = ControlToken::parse(&"ef".repeat(32)).unwrap();
    let error = admin
        .read_status(&format!("http://{address}"), &token)
        .expect_err("403 must fail");
    assert!(error.contains("403"), "{error}");
    assert!(error.contains("control_denied"), "{error}");
    assert!(!error.contains("super-secret"), "{error}");
    assert!(!error.contains("password"), "{error}");
    server.join().unwrap();
}

#[test]
fn http_auth_admin_rejects_a_status_without_a_state() {
    let (address, _request, server) = serve_once("200 OK", r#"{"label":"x"}"#);
    let admin = HttpAuthAdmin::new();
    let token = ControlToken::parse(&"12".repeat(32)).unwrap();
    let error = admin
        .read_status(&format!("http://{address}"), &token)
        .expect_err("missing state");
    assert!(error.contains("state"), "{error}");
    server.join().unwrap();
}

fn status(state: AuthState) -> AuthStatus {
    AuthStatus {
        round: None,
        state,
        label: state.label().to_string(),
        error: None,
        manual_reason: None,
        phase: None,
        detail: None,
    }
}

fn loaded() -> LoadOutcome {
    LoadOutcome::Loaded(Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "super-secret".to_string(),
    })
}

#[derive(Default)]
struct RecordingSurface {
    saved_account: std::cell::RefCell<String>,
    saved_detail: std::cell::RefCell<String>,
    can_clear: std::cell::Cell<bool>,
    can_continue: std::cell::Cell<bool>,
    manual_takeover: std::cell::Cell<bool>,
    overview_label: std::cell::RefCell<String>,
    overview_detail: std::cell::RefCell<String>,
    overview_tone: std::cell::Cell<Option<Tone>>,
    overview_pulse: std::cell::Cell<bool>,
    login_status: std::cell::RefCell<String>,
    credential_status: std::cell::RefCell<String>,
}

impl RecordingSurface {
    fn with_old_failure() -> Self {
        Self {
            login_status: std::cell::RefCell::new("登录未完成：等待本人确认 Duo 推送".to_string()),
            credential_status: std::cell::RefCell::new(
                "登录未完成：等待本人确认 Duo 推送".to_string(),
            ),
            ..Self::default()
        }
    }
}

impl AccountSurface for RecordingSurface {
    fn set_saved_account(&self, value: &str) {
        *self.saved_account.borrow_mut() = value.to_string();
    }

    fn set_saved_detail(&self, value: &str) {
        *self.saved_detail.borrow_mut() = value.to_string();
    }

    fn set_can_clear(&self, value: bool) {
        self.can_clear.set(value);
    }

    fn set_can_continue_login(&self, value: bool) {
        self.can_continue.set(value);
    }

    fn set_manual_takeover(&self, value: bool) {
        self.manual_takeover.set(value);
    }

    fn set_overview_label(&self, value: &str) {
        *self.overview_label.borrow_mut() = value.to_string();
    }

    fn set_overview_detail(&self, value: &str) {
        *self.overview_detail.borrow_mut() = value.to_string();
    }

    fn set_overview_tone(&self, tone: Tone) {
        self.overview_tone.set(Some(tone));
    }

    fn set_overview_pulse(&self, value: bool) {
        self.overview_pulse.set(value);
    }

    fn set_login_status(&self, value: &str) {
        *self.login_status.borrow_mut() = value.to_string();
    }

    fn set_credential_status(&self, value: &str) {
        *self.credential_status.borrow_mut() = value.to_string();
    }
}

#[test]
fn the_account_card_shows_the_saved_account_and_the_gateway_state() {
    let saved = LoadOutcome::Loaded(Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "super-secret".to_string(),
    });
    let view = account_view(&saved, Some(&AuthRead::Status(status(AuthState::Valid))));
    assert_eq!(view.saved_account, "someone@um.edu.mo");
    assert_eq!(view.state_value, "已登录");
    assert_eq!(view.state_tone, Tone::Good);
    assert_eq!(view.overview_label, "已登录");
    assert_eq!(view.overview_tone, Tone::Good);
    assert!(view.can_clear);
    assert!(!view.can_continue_login);
    assert!(!view.pulse, "a settled login must not pulse");
    assert!(!format!("{view:?}").contains("super-secret"));
}

#[test]
fn not_logged_in_stays_not_logged_in_in_the_overview_and_offers_login() {
    let saved = LoadOutcome::Loaded(Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "super-secret".to_string(),
    });
    let mut needs_login = status(AuthState::NeedsLogin);
    needs_login.manual_reason = Some("umpass_prefill_missing".to_string());
    let view = account_view(&saved, Some(&AuthRead::Status(needs_login)));
    assert_eq!(view.state_value, "尚未登录");
    assert_eq!(view.overview_label, "尚未登录");
    assert_eq!(view.state_tone, Tone::Warn);
    assert!(
        view.state_detail.contains("UMPASS"),
        "{}",
        view.state_detail
    );
    assert!(view.can_continue_login);
    assert!(view.can_clear);

    let logging_in = account_view(
        &saved,
        Some(&AuthRead::Status(status(AuthState::LoggingIn))),
    );
    assert_eq!(logging_in.state_value, "登录中");
    assert_eq!(logging_in.overview_label, "登录中");
    assert!(
        logging_in.pulse,
        "a login round keeps the status dot breathing"
    );
    assert!(!logging_in.can_continue_login);

    let failed = account_view(&saved, Some(&AuthRead::Status(status(AuthState::Failed))));
    assert_eq!(failed.state_value, "登录失败");
    assert_eq!(failed.state_tone, Tone::Bad);
    assert_eq!(failed.overview_label, "登录失败");
    assert!(!failed.pulse, "a settled failure must not pulse");
    assert!(failed.can_continue_login);
}

#[test]
fn unusable_credentials_are_reported_with_a_reentry_path() {
    let saved = LoadOutcome::Unusable("凭据缺少密码".to_string());
    let view = account_view(
        &saved,
        Some(&AuthRead::Status(status(AuthState::NeedsLogin))),
    );
    assert_eq!(view.saved_account, "已保存的账号信息无法读取");
    assert!(
        view.saved_detail.contains("凭据缺少密码"),
        "{}",
        view.saved_detail
    );
    assert!(view.can_clear);
    assert!(!view.can_continue_login, "re-entry must come first");
    assert_eq!(view.overview_label, "尚未登录");
}

#[test]
fn corrupt_credentials_show_the_reason_and_reentry_without_offering_continue() {
    let saved = LoadOutcome::Unusable("凭据缺少密码".to_string());
    let view = account_view(
        &saved,
        Some(&AuthRead::Status(status(AuthState::NeedsLogin))),
    );
    assert!(
        view.saved_detail.contains("凭据缺少密码"),
        "{}",
        view.saved_detail
    );
    assert!(
        view.overview_detail.contains("无法读取"),
        "{}",
        view.overview_detail
    );
    assert!(view.can_clear, "the unusable file must be removable");
    assert!(
        !view.can_continue_login,
        "corrupt credentials must never be submitted"
    );
    assert!(!view.clears_old_failure);

    let surface = RecordingSurface::with_old_failure();
    apply_account(&surface, &view);
    assert_eq!(
        *surface.login_status.borrow(),
        "登录未完成：等待本人确认 Duo 推送"
    );
    assert_eq!(
        *surface.credential_status.borrow(),
        "登录未完成：等待本人确认 Duo 推送"
    );
}

#[test]
fn a_duo_wait_is_progress_in_the_same_round_not_a_manual_takeover() {
    let saved = loaded();

    let mut awaiting = status(AuthState::LoggingIn);
    awaiting.phase = Some("awaiting_duo".to_string());
    let view = account_view(&saved, Some(&AuthRead::Status(awaiting)));
    assert_eq!(view.state_value, "正在完成 Duo 验证");
    assert_eq!(view.state_tone, Tone::Warn);
    assert!(
        !view.can_continue_login,
        "Duo 等待是同一轮进度，不应提供重复开轮"
    );
    assert!(view.clears_old_failure);

    let surface = RecordingSurface::with_old_failure();
    apply_account(&surface, &view);
    assert_eq!(*surface.login_status.borrow(), "");
    assert_eq!(*surface.credential_status.borrow(), "");

    let mut prompted = status(AuthState::LoggingIn);
    prompted.manual_reason = Some("duo_prompt_waiting".to_string());
    let view = account_view(&saved, Some(&AuthRead::Status(prompted)));
    assert_eq!(view.state_value, "正在完成 Duo 验证");
    assert!(view.state_detail.contains("Duo"), "{}", view.state_detail);
    assert!(!view.can_continue_login);
    assert!(view.clears_old_failure);
}

#[test]
fn a_valid_round_after_duo_shows_logged_in_and_clears_both_old_failure_messages() {
    let saved = loaded();
    let mut valid = status(AuthState::Valid);
    valid.phase = Some("awaiting_duo".to_string());
    let view = account_view(&saved, Some(&AuthRead::Status(valid)));
    assert_eq!(view.state_value, "已登录");
    assert_eq!(view.state_detail, "");
    assert_eq!(view.overview_label, "已登录");
    assert_eq!(view.overview_detail, "");
    assert!(view.clears_old_failure);

    let surface = RecordingSurface::with_old_failure();
    apply_account(&surface, &view);
    assert_eq!(*surface.login_status.borrow(), "");
    assert_eq!(*surface.credential_status.borrow(), "");
    assert_eq!(*surface.overview_label.borrow(), "已登录");
    assert_eq!(*surface.overview_detail.borrow(), "");
}

#[test]
fn an_account_mismatch_shows_the_reason_and_continue_without_auto_submitting() {
    let saved = loaded();
    let mut mismatch = status(AuthState::Failed);
    mismatch.manual_reason = Some("umpass_account_mismatch".to_string());
    let view = account_view(&saved, Some(&AuthRead::Status(mismatch)));
    assert_eq!(view.state_value, "登录失败");
    assert!(
        view.state_detail.contains("账号") && view.state_detail.contains("不一致"),
        "{}",
        view.state_detail
    );
    assert!(view.can_continue_login);
    assert!(!view.clears_old_failure);
}

#[test]
fn a_manual_takeover_keeps_its_reason_and_offers_continue_login() {
    let saved = loaded();
    let mut takeover = status(AuthState::Failed);
    takeover.manual_reason = Some("umpass_prefill_missing".to_string());
    let view = account_view(&saved, Some(&AuthRead::Status(takeover)));
    assert_eq!(view.state_value, "登录失败");
    assert!(
        view.state_detail.contains("UMPASS"),
        "{}",
        view.state_detail
    );
    assert!(view.can_continue_login);
    assert!(!view.clears_old_failure);

    let surface = RecordingSurface::with_old_failure();
    apply_account(&surface, &view);
    assert_eq!(
        *surface.login_status.borrow(),
        "登录未完成：等待本人确认 Duo 推送"
    );
    assert_eq!(
        *surface.credential_status.borrow(),
        "登录未完成：等待本人确认 Duo 推送"
    );
}

#[test]
fn the_first_open_intro_is_only_for_missing_credentials_until_dismissed() {
    assert!(intro_visible(false, &LoadOutcome::Missing));
    assert!(!intro_visible(true, &LoadOutcome::Missing));
    assert!(!intro_visible(false, &loaded()));
    assert!(!intro_visible(
        false,
        &LoadOutcome::Unusable("凭据缺少密码".to_string())
    ));
}

#[test]
fn missing_credentials_are_not_shown_as_configured() {
    let view = account_view(&LoadOutcome::Missing, None);
    assert_eq!(view.saved_account, "未配置账号");
    assert_eq!(view.state_value, "认证状态读取中");
    assert!(!view.can_clear);
    assert!(!view.can_continue_login);
}

#[test]
fn an_unreachable_gateway_keeps_its_reason_and_does_not_claim_login() {
    let saved = LoadOutcome::Loaded(Credentials {
        account: "someone@um.edu.mo".to_string(),
        password: "super-secret".to_string(),
    });
    let view = account_view(
        &saved,
        Some(&AuthRead::Unavailable("连接被拒绝".to_string())),
    );
    assert_eq!(view.state_value, "登录状态未知");
    assert_eq!(view.state_tone, Tone::Warn);
    assert!(view.state_detail.contains("连接被拒绝"));
    assert_eq!(view.overview_label, "登录状态未知");
    assert!(!view.can_continue_login);
    assert!(!format!("{view:?}").contains("super-secret"));
}

#[test]
fn the_tray_tooltip_reports_the_login_state_without_sensitive_values() {
    let valid = AuthRead::Status(status(AuthState::Valid));
    assert!(tray_tooltip(Some(&valid), false).contains("已登录"));
    let logging_in = AuthRead::Status(status(AuthState::LoggingIn));
    assert!(tray_tooltip(Some(&logging_in), false).contains("登录中"));
    assert!(tray_tooltip(None, false).contains("尚未登录"));
    let unreachable = AuthRead::Unavailable("连接被拒绝".to_string());
    assert!(!tray_tooltip(Some(&unreachable), false).contains("已登录"));
    assert!(tray_tooltip(None, true).contains("日志已暂停"));
    assert!(!tray_tooltip(None, true).contains("已登录"));
}

struct RecordingAuthAdmin {
    status: AuthStatus,
    started: std::sync::atomic::AtomicUsize,
}

impl AuthAdmin for RecordingAuthAdmin {
    fn read_status(&self, _base_url: &str, _token: &ControlToken) -> Result<AuthStatus, String> {
        Ok(self.status.clone())
    }

    fn verify(&self, _base_url: &str, _token: &ControlToken) -> Result<VerifyReport, String> {
        Ok(VerifyReport {
            verdict: VerifyVerdict::Valid,
            reason: None,
            upstream_status: Some(200),
            checked_epoch: 0,
            note: None,
        })
    }

    fn start_visible_login(
        &self,
        _base_url: &str,
        _token: &ControlToken,
    ) -> Result<AuthStatus, String> {
        self.started
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(AuthStatus {
            round: None,
            state: AuthState::LoggingIn,
            label: "登录中".to_string(),
            error: None,
            manual_reason: None,
            phase: None,
            detail: None,
        })
    }
}

#[test]
fn a_first_login_posts_exactly_one_visible_login() {
    let token = ControlToken::parse(&"34".repeat(32)).unwrap();
    let admin = RecordingAuthAdmin {
        status: status(AuthState::NeedsLogin),
        started: std::sync::atomic::AtomicUsize::new(0),
    };
    let auth = first_login(&admin, "http://127.0.0.1:7999", &token, &admin.status);
    assert!(matches!(
        auth,
        AuthRead::Status(AuthStatus {
            round: None,
            state: AuthState::LoggingIn,
            ..
        })
    ));
    assert_eq!(admin.started.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn a_running_auto_relogin_is_not_triggered_again() {
    let token = ControlToken::parse(&"56".repeat(32)).unwrap();
    let admin = RecordingAuthAdmin {
        status: status(AuthState::LoggingIn),
        started: std::sync::atomic::AtomicUsize::new(0),
    };
    let auth = first_login(&admin, "http://127.0.0.1:7999", &token, &admin.status);
    assert!(matches!(
        auth,
        AuthRead::Status(AuthStatus {
            round: None,
            state: AuthState::LoggingIn,
            ..
        })
    ));
    assert_eq!(admin.started.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn a_valid_login_does_not_open_the_visible_edge() {
    let token = ControlToken::parse(&"78".repeat(32)).unwrap();
    let admin = RecordingAuthAdmin {
        status: status(AuthState::Valid),
        started: std::sync::atomic::AtomicUsize::new(0),
    };
    let auth = first_login(&admin, "http://127.0.0.1:7999", &token, &admin.status);
    assert!(matches!(
        auth,
        AuthRead::Status(AuthStatus {
            round: None,
            state: AuthState::Valid,
            ..
        })
    ));
    assert_eq!(admin.started.load(std::sync::atomic::Ordering::SeqCst), 0);
}
