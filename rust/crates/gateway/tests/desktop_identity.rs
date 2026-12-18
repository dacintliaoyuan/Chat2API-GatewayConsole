mod support;

use um_gateway::desktop_identity::{Challenge, CHALLENGE_HEADER, PROOF_HEADER};

use support::{
    client_request, start_gateway, start_local_gateway_with, ClientRequest, ClientResponse,
    Gateway, StubUpstream, TempDir, ALLOWED_ORIGIN, CONTROL_TOKEN,
};

const CHALLENGE: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const EXPECTED_PROOF: &str = "510139666e27b2044fb14321742bff5771394bf4430b4df92e94f831c525e92e";
const OTHER_TOKEN: &str = "synthetic-other-control-token";

fn desktop_gateway(
    stub: &StubUpstream,
    temp: &TempDir,
    control_token: Option<(&str, &str)>,
) -> Gateway {
    start_local_gateway_with(stub, temp, |config| {
        config.desktop_instance = true;
        if let Some((name, value)) = control_token {
            config.control_token_file = Some(temp.write(name, value));
        }
    })
}

fn proof_for(gateway: &Gateway, challenge: &str) -> String {
    let response = client_request(
        gateway.addr,
        &ClientRequest::get("/health").header(CHALLENGE_HEADER, challenge),
    )
    .expect("proof health");
    assert_eq!(response.status, 200);
    response
        .header(PROOF_HEADER)
        .expect("desktop proof header")
        .to_string()
}

fn assert_no_token_leak(response: &ClientResponse, token: &str) {
    assert!(!String::from_utf8_lossy(&response.body).contains(token));
    assert!(response
        .headers
        .iter()
        .all(|(name, value)| !name.contains(token) && !value.contains(token)));
}

#[test]
fn desktop_local_health_proves_instance_without_changing_json() {
    let temp = TempDir::new("um-desktop-identity-");
    let stub = StubUpstream::start();
    let gateway = desktop_gateway(&stub, &temp, None);

    let plain = client_request(gateway.addr, &ClientRequest::get("/health")).expect("plain health");
    let response = client_request(
        gateway.addr,
        &ClientRequest::get("/health").header(CHALLENGE_HEADER, CHALLENGE),
    )
    .expect("proof health");

    assert_eq!(plain.status, 200);
    assert_eq!(response.status, 200);
    assert_eq!(response.json(), plain.json());
    assert_eq!(plain.header(PROOF_HEADER), None);
    assert_eq!(response.header(PROOF_HEADER), Some(EXPECTED_PROOF));
    assert_no_token_leak(&plain, CONTROL_TOKEN);
    assert_no_token_leak(&response, CONTROL_TOKEN);
}

#[test]
fn desktop_health_proof_changes_with_challenge_and_instance() {
    let stub = StubUpstream::start();
    let temp_a = TempDir::new("um-desktop-identity-a-");
    let temp_b = TempDir::new("um-desktop-identity-b-");
    let gateway_a = desktop_gateway(&stub, &temp_a, None);
    let gateway_b = desktop_gateway(&stub, &temp_b, Some(("other-control.token", OTHER_TOKEN)));

    let first = Challenge::generate().expect("first challenge");
    let second = Challenge::generate().expect("second challenge");
    assert_ne!(first.value(), second.value());

    let proof_a_first = proof_for(&gateway_a, first.value());
    let proof_a_second = proof_for(&gateway_a, second.value());
    let proof_b_first = proof_for(&gateway_b, first.value());

    assert_ne!(proof_a_first, proof_a_second);
    assert_ne!(proof_a_first, proof_b_first);
    assert!(first.accepts(CONTROL_TOKEN, &proof_a_first));
    assert!(!first.accepts(CONTROL_TOKEN, &proof_a_second));
    assert!(second.accepts(CONTROL_TOKEN, &proof_a_second));
    assert!(!second.accepts(CONTROL_TOKEN, &proof_a_first));
    assert!(first.accepts(OTHER_TOKEN, &proof_b_first));
    assert!(!first.accepts(CONTROL_TOKEN, &proof_b_first));
}

#[test]
fn desktop_health_proof_requires_valid_challenge_loopback_host_without_origin_and_health_path() {
    let temp = TempDir::new("um-desktop-identity-gates-");
    let stub = StubUpstream::start();
    let gateway = desktop_gateway(&stub, &temp, None);
    let challenge = Challenge::generate().expect("challenge");

    let plain = client_request(gateway.addr, &ClientRequest::get("/health")).expect("plain health");
    let valid = client_request(
        gateway.addr,
        &ClientRequest::get("/health").header(CHALLENGE_HEADER, challenge.value()),
    )
    .expect("valid health");
    let expected = valid
        .header(PROOF_HEADER)
        .expect("valid desktop proof")
        .to_string();
    assert_eq!(plain.status, 200);
    assert_eq!(valid.status, 200);
    assert_eq!(plain.header(PROOF_HEADER), None);
    assert_eq!(valid.json(), plain.json());
    assert!(challenge.accepts(CONTROL_TOKEN, &expected));

    let short = "a".repeat(63);
    let non_hex = "g".repeat(64);
    let long = "a".repeat(65);
    for invalid in ["", "abc", short.as_str(), non_hex.as_str(), long.as_str()] {
        let response = client_request(
            gateway.addr,
            &ClientRequest::get("/health").header(CHALLENGE_HEADER, invalid),
        )
        .expect("invalid challenge health");
        assert_eq!(response.status, 200);
        assert_eq!(
            response.header(PROOF_HEADER),
            None,
            "challenge {invalid:?} must not receive a proof"
        );
        assert_eq!(response.json(), plain.json());
    }

    let with_origin = client_request(
        gateway.addr,
        &ClientRequest::get("/health")
            .header(CHALLENGE_HEADER, challenge.value())
            .header("Origin", ALLOWED_ORIGIN),
    )
    .expect("origin health");
    assert_eq!(with_origin.status, 200);
    assert_eq!(with_origin.header(PROOF_HEADER), None);
    assert_eq!(with_origin.json(), plain.json());
    assert_no_token_leak(&with_origin, CONTROL_TOKEN);

    let foreign_host = client_request(
        gateway.addr,
        &ClientRequest::get("/health")
            .header(CHALLENGE_HEADER, challenge.value())
            .header("Host", "example.com"),
    )
    .expect("foreign host health");
    assert_eq!(foreign_host.status, 200);
    assert_eq!(foreign_host.header(PROOF_HEADER), None);

    let local_host = format!("localhost:{}", gateway.addr.port());
    let loopback_host = client_request(
        gateway.addr,
        &ClientRequest::get("/health")
            .header(CHALLENGE_HEADER, challenge.value())
            .header("Host", &local_host),
    )
    .expect("loopback host health");
    assert_eq!(loopback_host.status, 200);
    assert_eq!(loopback_host.header(PROOF_HEADER), Some(expected.as_str()));

    let root = client_request(
        gateway.addr,
        &ClientRequest::get("/").header(CHALLENGE_HEADER, challenge.value()),
    )
    .expect("root health");
    assert_eq!(root.status, 200);
    assert_eq!(root.header(PROOF_HEADER), None);

    let post = client_request(
        gateway.addr,
        &ClientRequest::post("/health", "").header(CHALLENGE_HEADER, challenge.value()),
    )
    .expect("post health");
    assert_eq!(post.status, 405);
    assert_eq!(post.header(PROOF_HEADER), None);
}

#[test]
fn ordinary_gateways_never_prove_desktop_identity() {
    let stub = StubUpstream::start();
    let temp_local = TempDir::new("um-desktop-identity-local-");
    let temp_cloud = TempDir::new("um-desktop-identity-cloud-");
    let local = start_local_gateway_with(&stub, &temp_local, |_| {});
    let cloud = start_gateway(&stub, &temp_cloud, false);
    let challenge = Challenge::generate().expect("challenge");

    for gateway in [&local, &cloud] {
        let response = client_request(
            gateway.addr,
            &ClientRequest::get("/health").header(CHALLENGE_HEADER, challenge.value()),
        )
        .expect("ordinary health");
        assert_eq!(response.status, 200);
        assert_eq!(response.header(PROOF_HEADER), None);
    }
}

#[test]
fn desktop_proof_never_replaces_control_authorization() {
    let temp = TempDir::new("um-desktop-identity-auth-");
    let stub = StubUpstream::start();
    let gateway = desktop_gateway(&stub, &temp, None);
    let challenge = Challenge::generate().expect("challenge");
    let proof = proof_for(&gateway, challenge.value());

    let denied = client_request(
        gateway.addr,
        &ClientRequest::get("/admin/connection")
            .header(CHALLENGE_HEADER, challenge.value())
            .header(PROOF_HEADER, &proof),
    )
    .expect("denied control request");
    assert_eq!(denied.status, 403);
    assert_eq!(denied.json()["error"]["code"], "control_denied_token");
    assert_eq!(denied.header(PROOF_HEADER), None);
    assert_no_token_leak(&denied, CONTROL_TOKEN);
    assert_no_token_leak(&denied, &proof);

    let proof_as_control = client_request(
        gateway.addr,
        &ClientRequest::get("/admin/connection").header("X-Admin-Control", &proof),
    )
    .expect("proof as control request");
    assert_eq!(proof_as_control.status, 403);
    assert_eq!(
        proof_as_control.json()["error"]["code"],
        "control_denied_token"
    );

    let allowed = client_request(
        gateway.addr,
        &ClientRequest::get("/admin/connection").header("X-Admin-Control", CONTROL_TOKEN),
    )
    .expect("allowed control request");
    assert_eq!(allowed.status, 200);
    assert_no_token_leak(&allowed, CONTROL_TOKEN);
}
