use std::collections::HashMap;
use std::fs;
use std::io::{self, Cursor, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};

use um_desktop::config::update::{
    self, CheckTrigger, UpdateChannel as PreferenceChannel, UpdatePreferences,
};
use um_desktop::updates::flow::{
    check_for_update, download_update, CheckOutcome, CheckSkip, DownloadFailure, FlowError,
    UpdateCheckRequest,
};
use um_desktop::updates::source::{
    CancellationToken, HttpRequest, HttpResponse, RedirectHost, RequestTarget, Transport,
    TransportFailure, UpdateError as SourceError,
};
use um_desktop::updates::{
    AttachmentKind, Sha256Digest, UpdateError, UpdateVersion, UPDATE_SIGNATURE_PREFIX,
};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct WorktreeTempDir {
    path: PathBuf,
}

impl WorktreeTempDir {
    fn new(label: &str) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("worktree root")
            .join("tmp")
            .join("um2api-s6-flow")
            .join("update-flow-tests");
        let path = root.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).expect("create test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for WorktreeTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct MockTransport {
    calls: Arc<Mutex<Vec<RequestTarget>>>,
    handler: Box<dyn Fn(&HttpRequest) -> Result<HttpResponse, TransportFailure> + Send + Sync>,
}

impl MockTransport {
    fn new(
        handler: impl Fn(&HttpRequest) -> Result<HttpResponse, TransportFailure> + Send + Sync + 'static,
    ) -> (Self, Arc<Mutex<Vec<RequestTarget>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&calls);
        let transport = Self {
            calls: Arc::clone(&calls),
            handler: Box::new(move |request| {
                recorded
                    .lock()
                    .expect("calls lock")
                    .push(request.target().clone());
                handler(request)
            }),
        };
        (transport, calls)
    }

    fn call_count(&self) -> usize {
        self.calls.lock().expect("calls lock").len()
    }
}

impl Transport for MockTransport {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, TransportFailure> {
        (self.handler)(request)
    }
}

fn no_network_transport() -> (MockTransport, Arc<Mutex<Vec<RequestTarget>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let transport = MockTransport {
        calls: Arc::clone(&calls),
        handler: Box::new(move |_request| {
            recorded
                .lock()
                .expect("calls lock")
                .push(RequestTarget::Releases);
            Err(TransportFailure::Network)
        }),
    };
    (transport, calls)
}

struct Fixture {
    public_key: [u8; 32],
    manifest_json: Vec<u8>,
    signature: [u8; 64],
    installer: Vec<u8>,
    portable: Vec<u8>,
}

impl Fixture {
    fn new(version: &str) -> Self {
        let installer = b"installer-payload-synthetic".to_vec();
        let portable = b"portable-payload-synthetic".to_vec();
        Self::with_digests(
            version,
            installer.clone(),
            portable.clone(),
            sha256_hex(&installer),
            sha256_hex(&portable),
        )
    }

    fn with_installer_digest(version: &str, digest: &str) -> Self {
        let installer = b"installer-payload-synthetic".to_vec();
        let portable = b"portable-payload-synthetic".to_vec();
        Self::with_digests(
            version,
            installer.clone(),
            portable.clone(),
            digest.to_string(),
            sha256_hex(&portable),
        )
    }

    fn with_digests(
        version: &str,
        installer: Vec<u8>,
        portable: Vec<u8>,
        installer_sha256: String,
        portable_sha256: String,
    ) -> Self {
        let manifest_json = json!({
            "schema": 1,
            "repository": "dacintliaoyuan/UM2API",
            "target": "windows-x86_64",
            "version": version,
            "notes": "本版本更新说明",
            "installer": {
                "name": "UM2API-Setup-x64.exe",
                "size": installer.len(),
                "sha256": installer_sha256,
            },
            "portable": {
                "name": "UM2API-Windows-x64.zip",
                "size": portable.len(),
                "sha256": portable_sha256,
            },
        })
        .to_string()
        .into_bytes();
        let random = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&random).expect("generate key");
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("key pair");
        let mut public_key = [0u8; 32];
        public_key.copy_from_slice(pair.public_key().as_ref());
        let mut message = Vec::with_capacity(UPDATE_SIGNATURE_PREFIX.len() + manifest_json.len());
        message.extend_from_slice(UPDATE_SIGNATURE_PREFIX);
        message.extend_from_slice(&manifest_json);
        let signature = pair.sign(&message);
        let mut signature_bytes = [0u8; 64];
        signature_bytes.copy_from_slice(signature.as_ref());
        Self {
            public_key,
            manifest_json,
            signature: signature_bytes,
            installer,
            portable,
        }
    }

    fn assets(&self) -> HashMap<u64, Vec<u8>> {
        HashMap::from([
            (100, self.manifest_json.clone()),
            (101, self.signature.to_vec()),
            (200, self.installer.clone()),
            (201, self.portable.clone()),
        ])
    }

    fn release(
        &self,
        tag: &str,
        draft: bool,
        prerelease: bool,
        installer_size: u64,
        portable_size: u64,
    ) -> Value {
        json!({
            "tag_name": tag,
            "draft": draft,
            "prerelease": prerelease,
            "assets": [
                {"name": "UM2API-update.json", "id": 100, "size": self.manifest_json.len()},
                {"name": "UM2API-update.json.sig", "id": 101, "size": 64},
                {"name": "UM2API-Setup-x64.exe", "id": 200, "size": installer_size},
                {"name": "UM2API-Windows-x64.zip", "id": 201, "size": portable_size},
            ],
        })
    }

    fn normal_release(&self, tag: &str, prerelease: bool) -> Value {
        self.release(
            tag,
            false,
            prerelease,
            self.installer.len() as u64,
            self.portable.len() as u64,
        )
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    let mut raw = [0u8; 32];
    raw.copy_from_slice(digest.as_ref());
    Sha256Digest::from_bytes(raw).to_hex()
}

fn releases_body(releases: Vec<Value>) -> Vec<u8> {
    serde_json::to_vec(&Value::Array(releases)).expect("releases json")
}

fn standard_transport(
    releases: Vec<u8>,
    assets: HashMap<u64, Vec<u8>>,
) -> (MockTransport, Arc<Mutex<Vec<RequestTarget>>>) {
    let releases_for_handler = Arc::new(releases);
    let assets_for_handler = Arc::new(assets);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let transport = MockTransport {
        calls: Arc::clone(&calls),
        handler: Box::new(move |request| {
            recorded
                .lock()
                .expect("calls lock")
                .push(request.target().clone());
            match request.target() {
                RequestTarget::Releases => {
                    let body = (*releases_for_handler).clone();
                    Ok(HttpResponse::new(200, Cursor::new(body.clone()))
                        .with_content_length(body.len() as u64))
                }
                RequestTarget::Asset { asset_id } => {
                    if assets_for_handler.contains_key(asset_id) {
                        Ok(HttpResponse::new(302, Cursor::new(Vec::new()))
                            .with_location("https://release-assets.githubusercontent.com/asset"))
                    } else {
                        Ok(HttpResponse::new(404, Cursor::new(Vec::new())))
                    }
                }
                RequestTarget::AssetRedirect { asset_id, .. } => {
                    let Some(body) = assets_for_handler.get(asset_id) else {
                        return Ok(HttpResponse::new(404, Cursor::new(Vec::new())));
                    };
                    Ok(HttpResponse::new(200, Cursor::new(body.clone()))
                        .with_content_length(body.len() as u64))
                }
            }
        }),
    };
    (transport, calls)
}

fn request<'a>(
    current: &str,
    config_path: &'a Path,
    channel: PreferenceChannel,
    trigger: CheckTrigger,
    now_unix: i64,
    key: Option<&'a [u8; 32]>,
) -> UpdateCheckRequest<'a> {
    UpdateCheckRequest {
        current_version: UpdateVersion::parse(current).expect("version"),
        desktop_config_path: config_path,
        channel,
        trigger,
        now_unix,
        trusted_public_key: key,
    }
}

fn candidate_from(
    fixture: &Fixture,
    current: &str,
    channel: PreferenceChannel,
    tag: &str,
    prerelease: bool,
) -> um_desktop::updates::flow::VerifiedUpdateCandidate {
    let (transport, _calls) = standard_transport(
        releases_body(vec![fixture.normal_release(tag, prerelease)]),
        fixture.assets(),
    );
    let dir = WorktreeTempDir::new("candidate");
    let config_path = dir.path().join("desktop.json");
    let outcome = check_for_update(
        &transport,
        &request(
            current,
            &config_path,
            channel,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("check");
    match outcome {
        CheckOutcome::UpdateAvailable(candidate) => candidate,
        other => panic!("expected candidate, got {other:?}"),
    }
}

fn staging_entries(parent: &Path) -> Vec<PathBuf> {
    match fs::read_dir(parent) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("um2api-update-"))
            })
            .collect(),
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("read staging parent: {error}"),
    }
}

#[test]
fn missing_public_key_disables_check_without_network() {
    let dir = WorktreeTempDir::new("missing-key");
    let config_path = dir.path().join("desktop.json");
    let (transport, calls) = no_network_transport();
    let request = request(
        "1.0.0",
        &config_path,
        PreferenceChannel::Stable,
        CheckTrigger::Automatic,
        1_700_000_000,
        None,
    );

    let outcome = check_for_update(&transport, &request, &CancellationToken::new());

    assert!(matches!(outcome, Err(FlowError::TrustedKeyMissing)));
    assert_eq!(transport.call_count(), 0);
    assert_eq!(calls.lock().expect("calls lock").len(), 0);
}

#[test]
fn automatic_check_records_attempt_and_manual_overrides_interval_without_changing_preferences() {
    let dir = WorktreeTempDir::new("auto-interval");
    let config_path = dir.path().join("desktop.json");
    let fixture = Fixture::new("1.0.1");
    let (transport, calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.1", false)]),
        fixture.assets(),
    );
    let now = 1_700_000_000;

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Automatic,
            now,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("first automatic check");
    match outcome {
        CheckOutcome::UpdateAvailable(candidate) => {
            assert_eq!(candidate.version().to_string(), "1.0.1");
            assert_eq!(candidate.notes(), "本版本更新说明");
            assert_eq!(candidate.signature(), &fixture.signature);
            assert_eq!(candidate.manifest_json(), fixture.manifest_json.as_slice());
        }
        other => panic!("expected update, got {other:?}"),
    }
    let preferences_path = dir.path().join("updates.json");
    let saved: Value =
        serde_json::from_slice(&fs::read(&preferences_path).expect("read preferences"))
            .expect("preferences json");
    assert_eq!(saved["last_auto_check_at"], json!(now));
    assert_eq!(saved["channel"], json!("stable"));
    let calls_after_first = calls.lock().expect("calls lock").len();
    assert!(calls_after_first >= 3);

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Automatic,
            now + 3_600,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("second automatic check");
    assert!(matches!(
        outcome,
        CheckOutcome::Skipped(CheckSkip::TooSoon { next_allowed_at })
            if next_allowed_at == now + 24 * 60 * 60
    ));
    assert_eq!(calls.lock().expect("calls lock").len(), calls_after_first);

    let preferences_before = fs::read(&preferences_path).expect("read preferences");
    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            now + 3_600,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("manual check");
    assert!(matches!(outcome, CheckOutcome::UpdateAvailable(_)));
    assert_eq!(
        fs::read(&preferences_path).expect("read preferences"),
        preferences_before
    );
}

fn candidate_from_release(
    fixture: &Fixture,
    release: Value,
    current: &str,
    channel: PreferenceChannel,
    key: &[u8; 32],
) -> um_desktop::updates::flow::VerifiedUpdateCandidate {
    let (transport, _calls) = standard_transport(releases_body(vec![release]), fixture.assets());
    let dir = WorktreeTempDir::new("candidate-release");
    let config_path = dir.path().join("desktop.json");
    let outcome = check_for_update(
        &transport,
        &request(
            current,
            &config_path,
            channel,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(key),
        ),
        &CancellationToken::new(),
    )
    .expect("check");
    match outcome {
        CheckOutcome::UpdateAvailable(candidate) => candidate,
        other => panic!("expected candidate, got {other:?}"),
    }
}

#[test]
fn loaded_channel_preference_wins_over_stale_request_and_is_not_rewritten() {
    let dir = WorktreeTempDir::new("stale-channel");
    let config_path = dir.path().join("desktop.json");
    let fixture = Fixture::new("1.1.0-rc.1");
    let (transport, calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.1.0-rc.1", true)]),
        fixture.assets(),
    );
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    preferences.select_channel(PreferenceChannel::Stable);
    update::save_for_config(&config_path, &preferences).expect("save preferences");
    let now = 1_700_000_000;

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Preview,
            CheckTrigger::Automatic,
            now,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("automatic check");
    assert!(matches!(outcome, CheckOutcome::NoUpdate { .. }));
    assert_eq!(calls.lock().expect("calls lock").len(), 1);
    let saved: Value =
        serde_json::from_slice(&fs::read(dir.path().join("updates.json")).expect("prefs"))
            .expect("prefs json");
    assert_eq!(saved["channel"], json!("stable"));
    assert_eq!(saved["last_auto_check_at"], json!(now));
    let before_manual = fs::read(dir.path().join("updates.json")).expect("prefs");

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Preview,
            CheckTrigger::Manual,
            now,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("manual check");
    assert!(matches!(outcome, CheckOutcome::NoUpdate { .. }));
    assert_eq!(
        fs::read(dir.path().join("updates.json")).expect("prefs"),
        before_manual
    );

    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    preferences.select_channel(PreferenceChannel::Preview);
    update::save_for_config(&config_path, &preferences).expect("save preview preference");
    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            now,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("manual check with preview preference");
    let candidate = match outcome {
        CheckOutcome::UpdateAvailable(candidate) => candidate,
        other => panic!("expected candidate, got {other:?}"),
    };
    assert_eq!(candidate.version().to_string(), "1.1.0-rc.1");
    let saved: Value =
        serde_json::from_slice(&fs::read(dir.path().join("updates.json")).expect("prefs"))
            .expect("prefs json");
    assert_eq!(saved["channel"], json!("preview"));
    let staging = dir.path().join("staging");
    fs::create_dir_all(&staging).expect("staging parent");
    let download = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        Some(&fixture.public_key),
        &CancellationToken::new(),
    )
    .expect("download with persisted channel");
    download.cleanup().expect("cleanup");
}

#[test]
fn disabled_preferences_and_manual_override() {
    let dir = WorktreeTempDir::new("disabled");
    let config_path = dir.path().join("desktop.json");
    let fixture = Fixture::new("1.0.1");
    let (transport, calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.1", false)]),
        fixture.assets(),
    );
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    preferences.set_auto_check(false);
    update::save_for_config(&config_path, &preferences).expect("save preferences");
    let before = fs::read(dir.path().join("updates.json")).expect("prefs");

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Automatic,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("automatic check");
    assert!(matches!(
        outcome,
        CheckOutcome::Skipped(CheckSkip::Disabled)
    ));
    assert_eq!(calls.lock().expect("calls lock").len(), 0);
    assert_eq!(
        fs::read(dir.path().join("updates.json")).expect("prefs"),
        before
    );

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("manual check");
    assert!(matches!(outcome, CheckOutcome::UpdateAvailable(_)));
    assert_eq!(
        fs::read(dir.path().join("updates.json")).expect("prefs"),
        before
    );
}

#[test]
fn clock_rollback_allows_automatic_check_and_reanchors_attempt_time() {
    let dir = WorktreeTempDir::new("clock-rollback");
    let config_path = dir.path().join("desktop.json");
    let fixture = Fixture::new("1.0.1");
    let now = 1_700_000_000;
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    preferences.record_automatic_check_attempt(now + 10_000);
    update::save_for_config(&config_path, &preferences).expect("save preferences");
    let (transport, _calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.1", false)]),
        fixture.assets(),
    );

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Automatic,
            now,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("automatic check after rollback");
    assert!(matches!(outcome, CheckOutcome::UpdateAvailable(_)));
    let saved: Value =
        serde_json::from_slice(&fs::read(dir.path().join("updates.json")).expect("prefs"))
            .expect("prefs json");
    assert_eq!(saved["last_auto_check_at"], json!(now));
}

#[test]
fn deferred_version_is_suppressed_for_automatic_but_manual_overrides() {
    let dir = WorktreeTempDir::new("deferred");
    let config_path = dir.path().join("desktop.json");
    let fixture = Fixture::new("1.0.1");
    let (transport, _calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.1", false)]),
        fixture.assets(),
    );
    let now = 1_700_000_000;
    let mut preferences = UpdatePreferences::initial_for_version("1.0.0");
    preferences
        .defer_version("1.0.1", now - 3_600)
        .expect("defer");
    update::save_for_config(&config_path, &preferences).expect("save preferences");

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Automatic,
            now,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("automatic check");
    assert!(matches!(
        outcome,
        CheckOutcome::Deferred { version } if version.to_string() == "1.0.1"
    ));
    let saved: Value =
        serde_json::from_slice(&fs::read(dir.path().join("updates.json")).expect("prefs"))
            .expect("prefs json");
    assert_eq!(saved["last_auto_check_at"], json!(now));
    assert_eq!(saved["deferred_version"], json!("1.0.1"));
    let before_manual = fs::read(dir.path().join("updates.json")).expect("prefs");

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            now,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("manual check");
    assert!(matches!(outcome, CheckOutcome::UpdateAvailable(_)));
    assert_eq!(
        fs::read(dir.path().join("updates.json")).expect("prefs"),
        before_manual
    );

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Automatic,
            now + 24 * 60 * 60,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("expired deferral");
    assert!(matches!(outcome, CheckOutcome::UpdateAvailable(_)));
}

#[test]
fn corrupt_or_unreadable_preferences_block_automatic_check_without_overwrite() {
    let dir = WorktreeTempDir::new("corrupt-prefs");
    let config_path = dir.path().join("desktop.json");
    let preferences_path = dir.path().join("updates.json");
    fs::write(&preferences_path, b"{not json").expect("write corrupt prefs");
    let fixture = Fixture::new("1.0.1");
    let (transport, calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.1", false)]),
        fixture.assets(),
    );

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Automatic,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("automatic check");
    assert!(matches!(
        outcome,
        CheckOutcome::Skipped(CheckSkip::PreferencesCorrupt)
    ));
    assert_eq!(calls.lock().expect("calls lock").len(), 0);
    assert_eq!(fs::read(&preferences_path).expect("prefs"), b"{not json");

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("manual check");
    assert!(matches!(outcome, CheckOutcome::UpdateAvailable(_)));
    assert_eq!(fs::read(&preferences_path).expect("prefs"), b"{not json");

    let dir = WorktreeTempDir::new("unreadable-prefs");
    let config_path = dir.path().join("desktop.json");
    let preferences_path = dir.path().join("updates.json");
    fs::create_dir_all(&preferences_path).expect("preferences dir");
    let (transport, calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.1", false)]),
        fixture.assets(),
    );
    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Automatic,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("automatic check");
    assert!(matches!(
        outcome,
        CheckOutcome::Skipped(CheckSkip::PreferencesUnreadable)
    ));
    assert_eq!(calls.lock().expect("calls lock").len(), 0);
    assert!(preferences_path.is_dir());
}

#[test]
fn channels_select_strictly_and_draft_releases_are_ignored() {
    let dir = WorktreeTempDir::new("channels");
    let config_path = dir.path().join("desktop.json");
    let rc = Fixture::new("1.1.0-rc.1");
    let (transport, calls) = standard_transport(
        releases_body(vec![rc.normal_release("v1.1.0-rc.1", true)]),
        rc.assets(),
    );
    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&rc.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("stable check");
    assert!(matches!(outcome, CheckOutcome::NoUpdate { .. }));
    assert_eq!(calls.lock().expect("calls lock").len(), 1);

    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Preview,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&rc.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("preview check");
    assert!(matches!(outcome, CheckOutcome::UpdateAvailable(_)));

    let stable = Fixture::new("1.1.0");
    let (transport, _calls) = standard_transport(
        releases_body(vec![stable.normal_release("v1.1.0", false)]),
        stable.assets(),
    );
    for channel in [PreferenceChannel::Stable, PreferenceChannel::Preview] {
        let outcome = check_for_update(
            &transport,
            &request(
                "1.0.0",
                &config_path,
                channel,
                CheckTrigger::Manual,
                1_700_000_000,
                Some(&stable.public_key),
            ),
            &CancellationToken::new(),
        )
        .expect("stable check");
        assert!(matches!(outcome, CheckOutcome::UpdateAvailable(_)));
    }

    let draft = rc.release(
        "v9.0.0",
        true,
        false,
        rc.installer.len() as u64,
        rc.portable.len() as u64,
    );
    let (transport, _calls) = standard_transport(releases_body(vec![draft]), rc.assets());
    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Preview,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&rc.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("draft check");
    assert!(matches!(outcome, CheckOutcome::NoUpdate { .. }));
}

#[test]
fn bad_signature_and_wrong_tag_never_expose_notes() {
    let dir = WorktreeTempDir::new("bad-signature");
    let config_path = dir.path().join("desktop.json");
    let fixture = Fixture::new("1.0.1");
    let mut assets = fixture.assets();
    let mut signature = fixture.signature;
    signature[0] ^= 0x01;
    assets.insert(101, signature.to_vec());
    let (transport, _calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.1", false)]),
        assets,
    );
    let error = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect_err("bad signature");
    assert!(matches!(
        error,
        FlowError::Manifest(UpdateError::InvalidSignature)
    ));
    assert!(!format!("{error}").contains("本版本更新说明"));
    assert!(!format!("{error:?}").contains("本版本更新说明"));

    let (transport, _calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.2", false)]),
        fixture.assets(),
    );
    let error = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect_err("wrong tag");
    assert!(matches!(
        error,
        FlowError::Source(SourceError::ReleaseMismatch(_))
            | FlowError::Manifest(UpdateError::ReleaseMismatch)
    ));
    assert!(!format!("{error:?}").contains("本版本更新说明"));
}

#[test]
fn no_update_is_distinct_from_source_errors() {
    let dir = WorktreeTempDir::new("no-update");
    let config_path = dir.path().join("desktop.json");
    let fixture = Fixture::new("1.0.0");
    let (transport, _calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.0", false)]),
        fixture.assets(),
    );
    let outcome = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect("no update");
    assert!(matches!(outcome, CheckOutcome::NoUpdate { .. }));

    let (transport, _calls) = MockTransport::new(|_| Err(TransportFailure::Timeout));
    let error = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &CancellationToken::new(),
    )
    .expect_err("source error");
    assert!(matches!(error, FlowError::Source(SourceError::Timeout)));
}

#[test]
fn download_installer_and_portable_verify_and_cleanup() {
    let fixture = Fixture::new("1.0.1");
    let candidate = candidate_from(
        &fixture,
        "1.0.0",
        PreferenceChannel::Stable,
        "v1.0.1",
        false,
    );
    for (kind, expected, asset_id) in [
        (AttachmentKind::Installer, &fixture.installer, 200),
        (AttachmentKind::Portable, &fixture.portable, 201),
    ] {
        let dir = WorktreeTempDir::new("download");
        let staging = dir.path().join("staging");
        fs::create_dir_all(&staging).expect("staging parent");
        let (transport, calls) = standard_transport(Vec::new(), fixture.assets());
        let download = download_update(
            &transport,
            &candidate,
            kind,
            &staging,
            Some(&fixture.public_key),
            &CancellationToken::new(),
        )
        .expect("download");
        assert_eq!(download.kind(), kind);
        assert_eq!(download.len(), expected.len() as u64);
        assert_eq!(
            download.attachment().sha256,
            candidate.attachment(kind).sha256
        );
        assert_eq!(fs::read(download.path()).expect("read download"), *expected);
        assert_eq!(
            download.path().file_name().and_then(|name| name.to_str()),
            Some(kind.name())
        );
        assert_eq!(staging_entries(&staging).len(), 1);
        assert_eq!(download.candidate().version(), candidate.version());
        assert_eq!(download.candidate().signature(), &fixture.signature);
        assert_eq!(
            download.candidate().manifest_json(),
            fixture.manifest_json.as_slice()
        );
        let calls = calls.lock().expect("calls lock");
        assert!(calls.contains(&RequestTarget::Asset { asset_id }));
        assert!(calls.contains(&RequestTarget::AssetRedirect {
            asset_id,
            host: RedirectHost::ReleaseAssets,
        }));
        drop(calls);
        download.cleanup().expect("cleanup");
        assert!(staging_entries(&staging).is_empty());
    }
}

#[test]
fn download_requires_trusted_key_and_reverifies_candidate() {
    let fixture = Fixture::new("1.0.1");
    let candidate = candidate_from(
        &fixture,
        "1.0.0",
        PreferenceChannel::Stable,
        "v1.0.1",
        false,
    );
    let dir = WorktreeTempDir::new("download-key");
    let staging = dir.path().join("staging");
    fs::create_dir_all(&staging).expect("staging parent");
    let (transport, _calls) = no_network_transport();

    let error = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        None,
        &CancellationToken::new(),
    )
    .expect_err("missing key");
    assert!(matches!(error, FlowError::TrustedKeyMissing));
    assert!(staging_entries(&staging).is_empty());

    let wrong_key = [0u8; 32];
    let error = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        Some(&wrong_key),
        &CancellationToken::new(),
    )
    .expect_err("wrong key");
    assert!(matches!(
        error,
        FlowError::Manifest(UpdateError::InvalidSignature)
    ));
    assert_eq!(transport.call_count(), 0);
    assert!(staging_entries(&staging).is_empty());

    let token = CancellationToken::new();
    token.cancel();
    let error = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        Some(&fixture.public_key),
        &token,
    )
    .expect_err("pre-cancelled download");
    assert!(matches!(
        error,
        FlowError::Download {
            reason: DownloadFailure::Cancelled,
            cleanup_failed: false,
        }
    ));
    assert_eq!(transport.call_count(), 0);
    assert!(staging_entries(&staging).is_empty());
}

#[test]
fn wrong_package_hash_or_size_fails_and_cleans_staging() {
    let fixture = Fixture::with_installer_digest("1.0.1", &"0".repeat(64));
    let candidate = candidate_from(
        &fixture,
        "1.0.0",
        PreferenceChannel::Stable,
        "v1.0.1",
        false,
    );
    let dir = WorktreeTempDir::new("wrong-hash");
    let staging = dir.path().join("staging");
    fs::create_dir_all(&staging).expect("staging parent");
    let (transport, _calls) = standard_transport(Vec::new(), fixture.assets());
    let error = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        Some(&fixture.public_key),
        &CancellationToken::new(),
    )
    .expect_err("hash mismatch");
    assert!(matches!(
        error,
        FlowError::Download {
            reason: DownloadFailure::Verification(UpdateError::AttachmentHashMismatch { .. }),
            cleanup_failed: false,
        }
    ));
    assert!(staging_entries(&staging).is_empty());

    let fixture = Fixture::new("1.0.1");
    let release = fixture.release(
        "v1.0.1",
        false,
        false,
        fixture.installer.len() as u64 + 1,
        fixture.portable.len() as u64,
    );
    let candidate = candidate_from_release(
        &fixture,
        release,
        "1.0.0",
        PreferenceChannel::Stable,
        &fixture.public_key,
    );
    let dir = WorktreeTempDir::new("wrong-size");
    let staging = dir.path().join("staging");
    fs::create_dir_all(&staging).expect("staging parent");
    let (transport, _calls) = standard_transport(Vec::new(), fixture.assets());
    let error = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        Some(&fixture.public_key),
        &CancellationToken::new(),
    )
    .expect_err("size mismatch");
    assert!(matches!(
        error,
        FlowError::Source(SourceError::AssetSizeMismatch)
    ));
    assert_eq!(transport.call_count(), 0);
    assert!(staging_entries(&staging).is_empty());
}

struct InterruptReader {
    first: Vec<u8>,
    sent: bool,
}

impl Read for InterruptReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.sent {
            return Err(io::Error::new(
                ErrorKind::ConnectionReset,
                "synthetic interruption",
            ));
        }
        self.sent = true;
        let count = self.first.len().min(buffer.len());
        buffer[..count].copy_from_slice(&self.first[..count]);
        Ok(count)
    }
}

fn asset_only_transport(
    body: impl Fn() -> Box<dyn Read + Send + Sync> + Send + Sync + 'static,
) -> MockTransport {
    MockTransport::new(move |request| match request.target() {
        RequestTarget::Asset { .. } => Ok(HttpResponse::new(302, Cursor::new(Vec::new()))
            .with_location("https://release-assets.githubusercontent.com/asset")),
        RequestTarget::AssetRedirect { .. } => Ok(HttpResponse::new(200, body())),
        RequestTarget::Releases => Ok(HttpResponse::new(404, Cursor::new(Vec::new()))),
    })
    .0
}

#[test]
fn transport_interruption_cleans_staging_and_keeps_source_error() {
    let fixture = Fixture::new("1.0.1");
    let candidate = candidate_from(
        &fixture,
        "1.0.0",
        PreferenceChannel::Stable,
        "v1.0.1",
        false,
    );
    let dir = WorktreeTempDir::new("interrupt");
    let staging = dir.path().join("staging");
    fs::create_dir_all(&staging).expect("staging parent");
    let transport = asset_only_transport(|| {
        Box::new(InterruptReader {
            first: b"partial".to_vec(),
            sent: false,
        })
    });
    let error = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        Some(&fixture.public_key),
        &CancellationToken::new(),
    )
    .expect_err("interrupted");
    assert!(matches!(
        error,
        FlowError::Download {
            reason: DownloadFailure::Source(SourceError::Network),
            cleanup_failed: false,
        }
    ));
    assert!(staging_entries(&staging).is_empty());
}

#[test]
fn interrupted_io_only_reports_user_cancellation_when_requested() {
    let fixture = Fixture::new("1.0.1");
    let candidate = candidate_from(
        &fixture,
        "1.0.0",
        PreferenceChannel::Stable,
        "v1.0.1",
        false,
    );
    for user_cancelled in [false, true] {
        let token = CancellationToken::new();
        let reader_token = token.clone();
        let dir = WorktreeTempDir::new("interrupted-kind");
        let staging = dir.path().join("staging");
        fs::create_dir_all(&staging).expect("staging parent");
        let transport = asset_only_transport(move || {
            Box::new(InterruptKindReader {
                first: b"partial".to_vec(),
                sent: false,
                cancel: user_cancelled.then(|| reader_token.clone()),
            })
        });
        let error = download_update(
            &transport,
            &candidate,
            AttachmentKind::Installer,
            &staging,
            Some(&fixture.public_key),
            &token,
        )
        .expect_err("interrupted kind");
        if user_cancelled {
            assert!(matches!(
                error,
                FlowError::Download {
                    reason: DownloadFailure::Cancelled,
                    cleanup_failed: false,
                }
            ));
        } else {
            assert!(
                matches!(
                    error,
                    FlowError::Download {
                        reason: DownloadFailure::Source(SourceError::Network),
                        cleanup_failed: false,
                    }
                ),
                "{error:?}"
            );
        }
        assert!(staging_entries(&staging).is_empty());
    }
}

struct InterruptKindReader {
    first: Vec<u8>,
    sent: bool,
    cancel: Option<CancellationToken>,
}

impl Read for InterruptKindReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.sent {
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
            return Err(io::Error::new(
                ErrorKind::Interrupted,
                "synthetic interrupted",
            ));
        }
        self.sent = true;
        let count = self.first.len().min(buffer.len());
        buffer[..count].copy_from_slice(&self.first[..count]);
        Ok(count)
    }
}

struct CancelReader {
    first: Vec<u8>,
    sent: bool,
    cancel: CancellationToken,
}

impl Read for CancelReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.sent {
            return Ok(0);
        }
        self.sent = true;
        let count = self.first.len().min(buffer.len());
        buffer[..count].copy_from_slice(&self.first[..count]);
        self.cancel.cancel();
        Ok(count)
    }
}

#[test]
fn cancellation_during_read_cleans_staging_and_reports_cancelled() {
    let fixture = Fixture::new("1.0.1");
    let candidate = candidate_from(
        &fixture,
        "1.0.0",
        PreferenceChannel::Stable,
        "v1.0.1",
        false,
    );
    let dir = WorktreeTempDir::new("cancel");
    let staging = dir.path().join("staging");
    fs::create_dir_all(&staging).expect("staging parent");
    let token = CancellationToken::new();
    let reader_token = token.clone();
    let transport = asset_only_transport(move || {
        Box::new(CancelReader {
            first: b"partial".to_vec(),
            sent: false,
            cancel: reader_token.clone(),
        })
    });
    let error = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        Some(&fixture.public_key),
        &token,
    )
    .expect_err("cancelled");
    assert!(matches!(
        error,
        FlowError::Download {
            reason: DownloadFailure::Cancelled,
            cleanup_failed: false,
        }
    ));
    assert!(staging_entries(&staging).is_empty());
}

#[test]
fn cancellation_before_download_and_during_check_does_not_return_candidate() {
    let fixture = Fixture::new("1.0.1");
    let dir = WorktreeTempDir::new("cancel-check");
    let config_path = dir.path().join("desktop.json");
    let token = CancellationToken::new();
    token.cancel();
    let (transport, calls) = standard_transport(
        releases_body(vec![fixture.normal_release("v1.0.1", false)]),
        fixture.assets(),
    );
    let error = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&fixture.public_key),
        ),
        &token,
    )
    .expect_err("pre-cancelled");
    assert!(matches!(error, FlowError::Source(SourceError::Cancelled)));
    assert_eq!(calls.lock().expect("calls lock").len(), 0);

    let token = CancellationToken::new();
    let signature_token = token.clone();
    let releases = releases_body(vec![fixture.normal_release("v1.0.1", false)]);
    let manifest = fixture.manifest_json.clone();
    let signature = fixture.signature.to_vec();
    let public_key = fixture.public_key;
    let (transport, _calls) = MockTransport::new(move |request| match request.target() {
        RequestTarget::Releases => Ok(HttpResponse::new(200, Cursor::new(releases.clone()))
            .with_content_length(releases.len() as u64)),
        RequestTarget::Asset { asset_id } if *asset_id == 100 => {
            Ok(HttpResponse::new(302, Cursor::new(Vec::new()))
                .with_location("https://release-assets.githubusercontent.com/manifest"))
        }
        RequestTarget::AssetRedirect { asset_id, .. } if *asset_id == 100 => {
            Ok(HttpResponse::new(200, Cursor::new(manifest.clone()))
                .with_content_length(manifest.len() as u64))
        }
        RequestTarget::Asset { asset_id } if *asset_id == 101 => {
            signature_token.cancel();
            Ok(HttpResponse::new(302, Cursor::new(Vec::new()))
                .with_location("https://release-assets.githubusercontent.com/asset"))
        }
        RequestTarget::AssetRedirect { asset_id, .. } if *asset_id == 101 => {
            Ok(HttpResponse::new(200, Cursor::new(signature.clone()))
                .with_content_length(signature.len() as u64))
        }
        _ => Ok(HttpResponse::new(404, Cursor::new(Vec::new()))),
    });
    let error = check_for_update(
        &transport,
        &request(
            "1.0.0",
            &config_path,
            PreferenceChannel::Stable,
            CheckTrigger::Manual,
            1_700_000_000,
            Some(&public_key),
        ),
        &token,
    )
    .expect_err("cancelled during check");
    assert!(matches!(error, FlowError::Source(SourceError::Cancelled)));
}

#[test]
fn cancellation_during_download_fetch_is_reported_as_download_cancelled() {
    let fixture = Fixture::new("1.0.1");
    let candidate = candidate_from(
        &fixture,
        "1.0.0",
        PreferenceChannel::Stable,
        "v1.0.1",
        false,
    );
    let dir = WorktreeTempDir::new("cancel-fetch");
    let staging = dir.path().join("staging");
    fs::create_dir_all(&staging).expect("staging parent");
    let token = CancellationToken::new();
    let request_token = token.clone();
    let (transport, _calls) = MockTransport::new(move |request| match request.target() {
        RequestTarget::Asset { .. } => {
            request_token.cancel();
            Ok(HttpResponse::new(302, Cursor::new(Vec::new()))
                .with_location("https://release-assets.githubusercontent.com/asset"))
        }
        _ => Ok(HttpResponse::new(404, Cursor::new(Vec::new()))),
    });
    let error = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        Some(&fixture.public_key),
        &token,
    )
    .expect_err("cancelled during fetch");
    assert!(
        matches!(
            error,
            FlowError::Download {
                reason: DownloadFailure::Cancelled,
                cleanup_failed: false,
            }
        ),
        "{error:?}"
    );
    assert!(staging_entries(&staging).is_empty());
}

struct PolluteThenInterruptReader {
    first: Vec<u8>,
    sent: bool,
    parent: PathBuf,
}

impl Read for PolluteThenInterruptReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.sent {
            return Err(io::Error::new(
                ErrorKind::ConnectionReset,
                "synthetic interruption",
            ));
        }
        self.sent = true;
        for directory in staging_entries(&self.parent) {
            if directory.is_dir() {
                fs::write(directory.join("extra-file.txt"), b"extra").expect("pollute staging");
            }
        }
        let count = self.first.len().min(buffer.len());
        buffer[..count].copy_from_slice(&self.first[..count]);
        Ok(count)
    }
}

#[test]
fn a_failed_creation_and_cleanup_retains_the_cause_without_exposing_paths() {
    use um_desktop::updates::staging::{CleanupError, StagingError};

    let error = FlowError::Staging(StagingError::CleanupFailed {
        reason: Box::new(StagingError::Io(io::Error::other("private-staging-path"))),
        cleanup: CleanupError::Io(io::Error::other("private-cleanup-path")),
    });
    for message in [format!("{error}"), format!("{error:?}")] {
        assert!(message.contains("CleanupFailed"));
        assert!(!message.contains("private-"));
    }
    assert!(matches!(
        error,
        FlowError::Staging(StagingError::CleanupFailed { reason, .. })
            if matches!(*reason, StagingError::Io(_))
    ));
}

#[test]
fn cleanup_failure_is_reported_explicitly() {
    let fixture = Fixture::new("1.0.1");
    let candidate = candidate_from(
        &fixture,
        "1.0.0",
        PreferenceChannel::Stable,
        "v1.0.1",
        false,
    );
    let dir = WorktreeTempDir::new("cleanup-failure");
    let staging = dir.path().join("staging");
    fs::create_dir_all(&staging).expect("staging parent");
    let staging_for_reader = staging.clone();
    let transport = asset_only_transport(move || {
        Box::new(PolluteThenInterruptReader {
            first: b"partial".to_vec(),
            sent: false,
            parent: staging_for_reader.clone(),
        })
    });
    let error = download_update(
        &transport,
        &candidate,
        AttachmentKind::Installer,
        &staging,
        Some(&fixture.public_key),
        &CancellationToken::new(),
    )
    .expect_err("cleanup failure");
    assert!(matches!(
        error,
        FlowError::Download {
            cleanup_failed: true,
            ..
        }
    ));
    assert!(format!("{error}").contains("清理失败"));
    drop(transport);
    let _ = fs::remove_dir_all(&staging);
}
