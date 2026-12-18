#[path = "../src/updates/source.rs"]
mod source;

use serde_json::{json, Value};
use source::{
    fetch_asset_reader, fetch_releases, fetch_small_asset, CancellationToken, HttpResponse,
    RedirectHost, Release, ReleaseAsset, RequestTarget, ResponseLimit, SmallAsset, SmallAssetKind,
    Transport, TransportFailure, UpdateError,
};
use std::collections::VecDeque;
use std::io::{self, Cursor, Read};
use std::sync::Mutex;

struct MockTransport {
    responses: Mutex<VecDeque<Result<HttpResponse, TransportFailure>>>,
    requests: Mutex<Vec<source::HttpRequest>>,
}

impl MockTransport {
    fn new(responses: Vec<Result<HttpResponse, TransportFailure>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<source::HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Transport for MockTransport {
    fn get(&self, request: &source::HttpRequest) -> Result<HttpResponse, TransportFailure> {
        self.requests.lock().unwrap().push(request.clone());
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request")
    }
}

fn read_asset(mut reader: source::AssetReader) -> Result<Vec<u8>, UpdateError> {
    let mut body = Vec::new();
    let mut chunk = [0u8; 3];
    loop {
        let count = reader.read_chunk(&mut chunk)?;
        if count == 0 {
            return Ok(body);
        }
        body.extend_from_slice(&chunk[..count]);
    }
}

fn release_with_asset(name: &str, id: u64, size: u64) -> Release {
    Release {
        tag_name: "v1.0.0".to_string(),
        draft: false,
        prerelease: false,
        assets: vec![ReleaseAsset {
            name: name.to_string(),
            id,
            size,
        }],
    }
}

#[test]
fn draft_package_is_rejected_before_the_first_request() {
    let mut release = release_with_asset("UM2API-Windows-x64.zip", 42, 12);
    release.draft = true;
    let transport = MockTransport::new(vec![]);
    assert!(matches!(
        fetch_asset_reader(
            &transport,
            &release,
            "UM2API-Windows-x64.zip",
            &CancellationToken::new()
        ),
        Err(UpdateError::ReleaseMismatch(_))
    ));
    assert!(transport.requests().is_empty());
}

fn valid_manifest_bytes() -> Vec<u8> {
    r#"{"schema":1,"repository":"dacintliaoyuan/UM2API","target":"windows-x86_64","version":"1.0.0-rc.1","notes":"本版本更新说明","installer":{"name":"UM2API-Setup-x64.exe","size":123,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"portable":{"name":"UM2API-Windows-x64.zip","size":456,"sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}"#
        .as_bytes()
        .to_vec()
}

fn release_with_manifest_assets(manifest: &[u8], signature: &[u8]) -> Release {
    release_with_manifest_assets_for(manifest, signature, "v1.0.0-rc.1", false, true)
}

fn release_with_manifest_assets_for(
    manifest: &[u8],
    signature: &[u8],
    tag_name: &str,
    draft: bool,
    prerelease: bool,
) -> Release {
    Release {
        tag_name: tag_name.to_string(),
        draft,
        prerelease,
        assets: vec![
            ReleaseAsset {
                name: "UM2API-update.json".to_string(),
                id: 100,
                size: manifest.len() as u64,
            },
            ReleaseAsset {
                name: "UM2API-update.json.sig".to_string(),
                id: 101,
                size: signature.len() as u64,
            },
        ],
    }
}

fn valid_manifest_value() -> Value {
    json!({
        "schema": 1,
        "repository": "dacintliaoyuan/UM2API",
        "target": "windows-x86_64",
        "version": "1.0.0-rc.1",
        "notes": "本版本更新说明",
        "installer": {
            "name": "UM2API-Setup-x64.exe",
            "size": 123,
            "sha256": "a".repeat(64),
        },
        "portable": {
            "name": "UM2API-Windows-x64.zip",
            "size": 456,
            "sha256": "b".repeat(64),
        },
    })
}

fn fetch_manifest_with_release(release: &Release, raw: Vec<u8>) -> Result<SmallAsset, UpdateError> {
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new(raw)))]);
    fetch_small_asset(
        &transport,
        release,
        SmallAssetKind::Manifest,
        &CancellationToken::new(),
    )
}

fn assert_manifest_error(
    value: &Value,
    tag_name: &str,
    prerelease: bool,
    check: impl Fn(&UpdateError) -> bool,
) {
    let raw = serde_json::to_vec(value).unwrap();
    let release = release_with_manifest_assets_for(&raw, &[0u8; 64], tag_name, false, prerelease);
    let error = fetch_manifest_with_release(&release, raw).err().unwrap();
    assert!(check(&error), "unexpected error: {error:?}");
}

#[test]
fn release_list_uses_the_fixed_anonymous_endpoint_and_keeps_only_safe_fields() {
    let body = r#"[
        {
            "tag_name": "v1.0.0-rc.1",
            "draft": false,
            "prerelease": true,
            "body": "private release text",
            "url": "https://example.invalid/body-url",
            "author": {"login": "ignored-author"},
            "assets": [
                {
                    "name": "UM2API-update.json",
                    "id": 41,
                    "size": 321,
                    "url": "https://example.invalid/asset-url",
                    "browser_download_url": "https://example.invalid/browser-url"
                }
            ]
        }
    ]"#;
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new(body)))]);

    let releases = fetch_releases(&transport, &CancellationToken::new()).unwrap();

    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].tag_name, "v1.0.0-rc.1");
    assert!(!releases[0].draft);
    assert!(releases[0].prerelease);
    assert_eq!(releases[0].assets.len(), 1);
    assert_eq!(releases[0].assets[0].name, "UM2API-update.json");
    assert_eq!(releases[0].assets[0].id, 41);
    assert_eq!(releases[0].assets[0].size, 321);

    let requests = transport.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target(), &RequestTarget::Releases);
    assert_eq!(
        requests[0].url(),
        "https://api.github.com/repos/dacintliaoyuan/UM2API/releases?per_page=100"
    );
    assert_eq!(requests[0].accept(), "application/vnd.github+json");
    assert_eq!(requests[0].user_agent(), "UM2API");
}

#[test]
fn empty_release_list_is_an_error() {
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new("[]")))]);

    assert!(matches!(
        fetch_releases(&transport, &CancellationToken::new()),
        Err(UpdateError::EmptyReleases)
    ));
}

#[test]
fn asset_reader_selects_by_exact_name_and_reads_a_direct_200() {
    let release = Release {
        tag_name: "v1.0.0".to_string(),
        draft: false,
        prerelease: false,
        assets: vec![
            ReleaseAsset {
                name: "UM2API-Windows-x64.zip".to_string(),
                id: 7,
                size: 4,
            },
            ReleaseAsset {
                name: "UM2API-Setup-x64.exe".to_string(),
                id: 8,
                size: 5,
            },
        ],
    };
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new(b"data!")))]);

    let reader = fetch_asset_reader(
        &transport,
        &release,
        "UM2API-Setup-x64.exe",
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(reader.expected_size(), 5);
    assert_eq!(read_asset(reader).unwrap(), b"data!");

    let requests = transport.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target(), &RequestTarget::Asset { asset_id: 8 });
    assert_eq!(
        requests[0].url(),
        "https://api.github.com/repos/dacintliaoyuan/UM2API/releases/assets/8"
    );
    assert_eq!(requests[0].accept(), "application/octet-stream");
    assert_eq!(requests[0].user_agent(), "UM2API");
}

#[test]
fn asset_reader_follows_one_checked_302_to_each_allowed_host() {
    for (location, host) in [
        (
            "https://release-assets.githubusercontent.com/github-production-release-asset/file?secret=one",
            RedirectHost::ReleaseAssets,
        ),
        (
            "https://objects.githubusercontent.com/github-production-release-asset/file?secret=two",
            RedirectHost::Objects,
        ),
    ] {
        let release = release_with_asset("UM2API-Windows-x64.zip", 41, 4);
        let transport = MockTransport::new(vec![
            Ok(HttpResponse::new(302, Cursor::new("")).with_location(location)),
            Ok(HttpResponse::new(200, Cursor::new(b"data"))),
        ]);

        let reader = fetch_asset_reader(
            &transport,
            &release,
            "UM2API-Windows-x64.zip",
            &CancellationToken::new(),
        )
        .unwrap();

        assert_eq!(read_asset(reader).unwrap(), b"data");
        let requests = transport.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].target(),
            &RequestTarget::Asset { asset_id: 41 }
        );
        assert_eq!(
            requests[1].target(),
            &RequestTarget::AssetRedirect {
                asset_id: 41,
                host
            }
        );
        assert_eq!(requests[1].url(), location);
        assert_eq!(requests[1].accept(), "application/octet-stream");
        assert_eq!(requests[1].user_agent(), "UM2API");
    }
}

#[test]
fn asset_selection_rejects_missing_duplicate_or_invalid_size_assets() {
    let cancel = CancellationToken::new();
    let transport = MockTransport::new(Vec::new());

    let missing = Release {
        tag_name: "v1.0.0".to_string(),
        draft: false,
        prerelease: false,
        assets: vec![ReleaseAsset {
            name: "UM2API-Windows-x64.zip.other".to_string(),
            id: 1,
            size: 4,
        }],
    };
    assert!(matches!(
        fetch_asset_reader(&transport, &missing, "UM2API-Windows-x64.zip", &cancel),
        Err(UpdateError::AssetNotFound)
    ));

    let duplicate = Release {
        tag_name: "v1.0.0".to_string(),
        draft: false,
        prerelease: false,
        assets: vec![
            ReleaseAsset {
                name: "UM2API-Windows-x64.zip".to_string(),
                id: 1,
                size: 4,
            },
            ReleaseAsset {
                name: "UM2API-Windows-x64.zip".to_string(),
                id: 2,
                size: 4,
            },
        ],
    };
    assert!(matches!(
        fetch_asset_reader(&transport, &duplicate, "UM2API-Windows-x64.zip", &cancel),
        Err(UpdateError::AmbiguousAsset)
    ));

    for size in [0, 512 * 1024 * 1024 + 1] {
        let invalid_size = release_with_asset("UM2API-Windows-x64.zip", 1, size);
        assert!(matches!(
            fetch_asset_reader(&transport, &invalid_size, "UM2API-Windows-x64.zip", &cancel),
            Err(UpdateError::InvalidAssetSize)
        ));
    }
    assert!(transport.requests().is_empty());
}

#[test]
fn small_asset_fetches_manifest_raw_bytes_and_signature_separately() {
    let manifest_bytes = valid_manifest_bytes();
    let signature = [0x5au8; 64];
    let release = release_with_manifest_assets(&manifest_bytes, &signature);

    let manifest_transport = MockTransport::new(vec![Ok(HttpResponse::new(
        200,
        Cursor::new(manifest_bytes.clone()),
    ))]);
    let SmallAsset::Manifest(fetched) = fetch_small_asset(
        &manifest_transport,
        &release,
        SmallAssetKind::Manifest,
        &CancellationToken::new(),
    )
    .unwrap() else {
        panic!("expected manifest");
    };
    assert_eq!(fetched.raw, manifest_bytes);
    assert_eq!(fetched.manifest.version, "1.0.0-rc.1");
    assert_eq!(fetched.manifest.notes, "本版本更新说明");
    assert_eq!(fetched.manifest.installer.name, "UM2API-Setup-x64.exe");
    assert_eq!(fetched.manifest.installer.size, 123);
    assert_eq!(fetched.manifest.portable.name, "UM2API-Windows-x64.zip");
    assert_eq!(fetched.manifest.portable.size, 456);
    assert_eq!(
        manifest_transport.requests()[0].target(),
        &RequestTarget::Asset { asset_id: 100 }
    );
    assert_eq!(
        manifest_transport.requests()[0].url(),
        "https://api.github.com/repos/dacintliaoyuan/UM2API/releases/assets/100"
    );

    let signature_transport =
        MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new(signature)))]);
    let SmallAsset::Signature(fetched_signature) = fetch_small_asset(
        &signature_transport,
        &release,
        SmallAssetKind::Signature,
        &CancellationToken::new(),
    )
    .unwrap() else {
        panic!("expected signature");
    };
    assert_eq!(fetched_signature, signature);
    assert_eq!(
        signature_transport.requests()[0].target(),
        &RequestTarget::Asset { asset_id: 101 }
    );
}

struct CancelAfterRead {
    token: CancellationToken,
    chunk: Vec<u8>,
    sent: bool,
}

impl Read for CancelAfterRead {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.sent {
            return Ok(0);
        }
        self.sent = true;
        let count = self.chunk.len().min(buffer.len());
        buffer[..count].copy_from_slice(&self.chunk[..count]);
        self.token.cancel();
        Ok(count)
    }
}

struct FailingRead {
    kind: io::ErrorKind,
}

impl Read for FailingRead {
    fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(self.kind, "synthetic reader failure"))
    }
}

#[test]
fn asset_reader_checks_cancel_and_progress_around_every_chunk() {
    let release = release_with_asset("UM2API-Windows-x64.zip", 41, 4);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new(b"data")))]);
    assert!(matches!(
        fetch_asset_reader(&transport, &release, "UM2API-Windows-x64.zip", &cancelled),
        Err(UpdateError::Cancelled)
    ));
    assert!(transport.requests().is_empty());

    let token = CancellationToken::new();
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(
        200,
        CancelAfterRead {
            token: token.clone(),
            chunk: b"da".to_vec(),
            sent: false,
        },
    ))]);
    let mut reader =
        fetch_asset_reader(&transport, &release, "UM2API-Windows-x64.zip", &token).unwrap();
    let mut output = [0u8; 4];
    assert_eq!(reader.read_chunk(&mut output), Err(UpdateError::Cancelled));
    assert_eq!(reader.bytes_read(), 0);
    assert_eq!(token.asset_bytes_received(), 0);
}

#[test]
fn asset_reader_requires_the_full_exact_size_and_reads_to_eof() {
    let release = release_with_asset("UM2API-Windows-x64.zip", 41, 5);
    let incomplete = MockTransport::new(vec![Ok(
        HttpResponse::new(200, Cursor::new(b"data")).with_content_length(5)
    )]);
    let reader = fetch_asset_reader(
        &incomplete,
        &release,
        "UM2API-Windows-x64.zip",
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(read_asset(reader), Err(UpdateError::IncompleteResponse));

    let extra = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new(b"data!!")))]);
    let reader = fetch_asset_reader(
        &extra,
        &release,
        "UM2API-Windows-x64.zip",
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(read_asset(reader), Err(UpdateError::AssetSizeMismatch));

    let lying_length = MockTransport::new(vec![Ok(
        HttpResponse::new(200, Cursor::new(b"data!")).with_content_length(1)
    )]);
    let progress = CancellationToken::new();
    let mut reader =
        fetch_asset_reader(&lying_length, &release, "UM2API-Windows-x64.zip", &progress).unwrap();
    let mut output = Vec::new();
    let mut chunk = [0u8; 2];
    loop {
        let count = reader.read_chunk(&mut chunk).unwrap();
        if count == 0 {
            break;
        }
        output.extend_from_slice(&chunk[..count]);
    }
    assert_eq!(output, b"data!");
    assert_eq!(reader.bytes_read(), 5);
    assert_eq!(progress.asset_bytes_received(), 5);
}

#[test]
fn intermittent_reads_resume_during_payload_and_eof_checks() {
    struct Interrupted(bool);
    impl Read for Interrupted {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                Ok(0)
            } else {
                Err(io::ErrorKind::Interrupted.into())
            }
        }
    }
    let payload = Interrupted(false)
        .chain(&b"demo"[..])
        .chain(Interrupted(false));
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, payload))]);
    let name = "UM2API-Windows-x64.zip";
    let release = release_with_asset(name, 41, 4);
    let reader = fetch_asset_reader(&transport, &release, name, &CancellationToken::new()).unwrap();
    assert_eq!(read_asset(reader).unwrap(), b"demo");
}

#[test]
fn asset_reader_maps_reader_timeouts_and_network_failures() {
    let release = release_with_asset("UM2API-Windows-x64.zip", 41, 4);
    for (kind, expected) in [
        (io::ErrorKind::TimedOut, UpdateError::Timeout),
        (io::ErrorKind::ConnectionReset, UpdateError::Network),
    ] {
        let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, FailingRead { kind }))]);
        let reader = fetch_asset_reader(
            &transport,
            &release,
            "UM2API-Windows-x64.zip",
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(read_asset(reader), Err(expected));
    }
}

#[test]
fn content_length_over_limit_fails_before_reading_the_body() {
    struct PanicOnRead;
    impl Read for PanicOnRead {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            panic!("body must not be read");
        }
    }

    let release = release_with_asset("UM2API-Windows-x64.zip", 41, 4);
    let transport = MockTransport::new(vec![Ok(
        HttpResponse::new(200, PanicOnRead).with_content_length(512 * 1024 * 1024 + 1)
    )]);
    assert!(matches!(
        fetch_asset_reader(
            &transport,
            &release,
            "UM2API-Windows-x64.zip",
            &CancellationToken::new()
        ),
        Err(UpdateError::LimitExceeded(ResponseLimit::Asset))
    ));
}

#[test]
fn list_limit_is_enforced_from_actual_bytes_not_content_length() {
    let too_large = vec![b' '; 4 * 1024 * 1024 + 1];
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new(too_large)))]);
    assert_eq!(
        fetch_releases(&transport, &CancellationToken::new()),
        Err(UpdateError::LimitExceeded(ResponseLimit::ReleaseList))
    );

    let transport = MockTransport::new(vec![Ok(
        HttpResponse::new(200, Cursor::new("[]")).with_content_length(4 * 1024 * 1024 + 1)
    )]);
    assert_eq!(
        fetch_releases(&transport, &CancellationToken::new()),
        Err(UpdateError::LimitExceeded(ResponseLimit::ReleaseList))
    );
}

#[test]
fn transport_and_status_failures_are_classified_without_following_redirects() {
    let release = release_with_asset("UM2API-Windows-x64.zip", 41, 4);
    let cancel = CancellationToken::new();

    let timeout = MockTransport::new(vec![Err(TransportFailure::Timeout)]);
    assert_eq!(fetch_releases(&timeout, &cancel), Err(UpdateError::Timeout));
    let network = MockTransport::new(vec![Err(TransportFailure::Network)]);
    assert_eq!(fetch_releases(&network, &cancel), Err(UpdateError::Network));

    for (status, expected) in [
        (429, UpdateError::RateLimited),
        (403, UpdateError::RateLimited),
        (404, UpdateError::NotFound),
        (500, UpdateError::UnexpectedStatus(500)),
        (302, UpdateError::InvalidRedirect),
    ] {
        let transport = MockTransport::new(vec![Ok(HttpResponse::new(
            status,
            Cursor::new("secret body"),
        )
        .with_location("https://evil.example/?token=secret"))]);
        let error = fetch_releases(&transport, &cancel).unwrap_err();
        assert_eq!(error, expected);
        assert!(!format!("{error:?} {error}").contains("secret"));
        assert_eq!(transport.requests().len(), 1);
    }

    for location in [
        "http://objects.githubusercontent.com/file?token=secret",
        "https://objects.githubusercontent.com.evil.example/file?token=secret",
        "https://objects.githubusercontent.com@evil.example/file?token=secret",
        "https://objects.githubusercontent.com:443/file?token=secret",
        "https://objects.githubusercontent.com%2eevil.example/file?token=secret",
        "https://objects.githubusercontent.com\\@evil.example/file?token=secret",
        "https://objects.githubusercontent.com/file?token=secret#fragment",
    ] {
        let transport = MockTransport::new(vec![
            Ok(HttpResponse::new(302, Cursor::new("")).with_location(location)),
            Ok(HttpResponse::new(200, Cursor::new(b"data"))),
        ]);
        let error = fetch_asset_reader(&transport, &release, "UM2API-Windows-x64.zip", &cancel)
            .err()
            .unwrap();
        assert_eq!(error, UpdateError::InvalidRedirect);
        assert!(!format!("{error:?} {error}").contains("secret"));
        assert_eq!(transport.requests().len(), 1);
    }

    let multiple = MockTransport::new(vec![Ok(HttpResponse::new(302, Cursor::new(""))
        .with_locations(vec![
            "https://objects.githubusercontent.com/a?token=secret".to_string(),
            "https://release-assets.githubusercontent.com/b?token=secret".to_string(),
        ]))]);
    assert_eq!(
        fetch_asset_reader(&multiple, &release, "UM2API-Windows-x64.zip", &cancel).err(),
        Some(UpdateError::InvalidRedirect)
    );
    assert_eq!(multiple.requests().len(), 1);

    let second_redirect = MockTransport::new(vec![
        Ok(HttpResponse::new(302, Cursor::new(""))
            .with_location("https://objects.githubusercontent.com/a?token=secret")),
        Ok(HttpResponse::new(302, Cursor::new(""))
            .with_location("https://objects.githubusercontent.com/b?token=secret")),
        Ok(HttpResponse::new(200, Cursor::new(b"data"))),
    ]);
    assert_eq!(
        fetch_asset_reader(
            &second_redirect,
            &release,
            "UM2API-Windows-x64.zip",
            &cancel
        )
        .err(),
        Some(UpdateError::InvalidRedirect)
    );
    assert_eq!(second_redirect.requests().len(), 2);
}

#[test]
fn manifest_rejects_duplicate_unknown_missing_and_wrong_fixed_fields() {
    let mut value = valid_manifest_value();
    value["extra"] = json!(true);
    assert_manifest_error(&value, "v1.0.0-rc.1", true, |error| {
        matches!(error, UpdateError::InvalidManifest(_))
    });

    let mut value = valid_manifest_value();
    value["installer"]["extra"] = json!(true);
    assert_manifest_error(&value, "v1.0.0-rc.1", true, |error| {
        matches!(error, UpdateError::InvalidManifest(_))
    });

    for (field, replacement) in [
        ("schema", json!(2)),
        ("repository", json!("dacintliaoyuan/other")),
        ("target", json!("windows-aarch64")),
        ("version", json!("v1.0.0-rc.1")),
        ("notes", json!(" \n\t ")),
    ] {
        let mut value = valid_manifest_value();
        value[field] = replacement;
        assert_manifest_error(&value, "v1.0.0-rc.1", true, |error| {
            matches!(error, UpdateError::InvalidManifest(_))
        });
    }

    let mut missing = valid_manifest_value();
    missing.as_object_mut().unwrap().remove("notes");
    assert_manifest_error(&missing, "v1.0.0-rc.1", true, |error| {
        matches!(error, UpdateError::InvalidManifest(_))
    });

    for (section, field, replacement) in [
        ("installer", "name", json!("UM2API-Setup-arm64.exe")),
        ("portable", "name", json!("UM2API-Windows-arm64.zip")),
        ("installer", "size", json!(0)),
        ("portable", "size", json!(512 * 1024 * 1024 + 1)),
        ("installer", "sha256", json!("A".repeat(64))),
        ("portable", "sha256", json!("b".repeat(63))),
    ] {
        let mut value = valid_manifest_value();
        value[section][field] = replacement;
        assert_manifest_error(&value, "v1.0.0-rc.1", true, |error| {
            matches!(error, UpdateError::InvalidManifest(_))
        });
    }

    let valid = serde_json::to_string(&valid_manifest_value()).unwrap();
    let duplicate_top = valid.replacen("{\"schema\":1,", "{\"schema\":1,\"schema\":1,", 1);
    let duplicate_nested = valid.replacen(
        "\"installer\":{\"name\":",
        "\"installer\":{\"name\":\"x\",\"name\":",
        1,
    );
    for raw in [
        format!("\u{feff}{valid}").into_bytes(),
        duplicate_top.into_bytes(),
        duplicate_nested.into_bytes(),
        vec![0xff, 0xfe],
        format!("{valid} trailing").into_bytes(),
    ] {
        let release = release_with_manifest_assets(&raw, &[0u8; 64]);
        assert!(matches!(
            fetch_manifest_with_release(&release, raw),
            Err(UpdateError::InvalidManifest(_))
        ));
    }
}

#[test]
fn manifest_validates_versions_notes_and_package_limits() {
    for (version, prerelease) in [
        ("0.0.0", false),
        ("1.0.0", false),
        ("2147483647.2147483647.2147483647", false),
        ("1.0.0-preview.0", true),
        ("1.0.0-rc.2147483647", true),
    ] {
        let mut value = valid_manifest_value();
        value["version"] = json!(version);
        value["notes"] = json!("  第一行\n\t第二行  ");
        let raw = serde_json::to_vec(&value).unwrap();
        let release = release_with_manifest_assets_for(
            &raw,
            &[0u8; 64],
            &format!("v{version}"),
            false,
            prerelease,
        );
        let SmallAsset::Manifest(fetched) = fetch_manifest_with_release(&release, raw).unwrap()
        else {
            panic!("expected manifest");
        };
        assert_eq!(fetched.manifest.version, version);
        assert_eq!(fetched.manifest.notes, "  第一行\n\t第二行  ");
    }

    for version in [
        "v1.0.0",
        "1.0",
        "1.0.0.0",
        "1.0.0+build",
        "1.0.0-rc",
        "1.0.0-rc.01",
        "1.0.0-preview.2147483648",
        "01.0.0",
        "1.00.0",
        "1.0.0-beta.1",
        "1.0.0-RC.1",
        "1.0.0-rc.1.2",
        "1.0.0--rc.1",
    ] {
        let mut value = valid_manifest_value();
        value["version"] = json!(version);
        assert_manifest_error(&value, &format!("v{version}"), true, |error| {
            matches!(error, UpdateError::InvalidManifest(_))
        });
    }

    for notes in [
        json!("第一行\r\n第二行"),
        json!("第一行\u{0000}第二行"),
        json!("第一行\u{007f}第二行"),
        json!("a".repeat(16_385)),
    ] {
        let mut value = valid_manifest_value();
        value["notes"] = notes;
        assert_manifest_error(&value, "v1.0.0-rc.1", true, |error| match error {
            UpdateError::LimitExceeded(ResponseLimit::Notes) => true,
            UpdateError::InvalidManifest(_) => true,
            _ => false,
        });
    }
}

#[test]
fn manifest_must_match_the_exact_release_tag_channel_and_non_draft_state() {
    for (tag, prerelease) in [
        ("v1.0.0", true),
        ("v1.0.0-rc.2", true),
        ("v1.0.0-rc.1", false),
    ] {
        let value = valid_manifest_value();
        assert_manifest_error(&value, tag, prerelease, |error| {
            matches!(error, UpdateError::ReleaseMismatch(_))
        });
    }

    let value = valid_manifest_value();
    let raw = serde_json::to_vec(&value).unwrap();
    let draft = release_with_manifest_assets_for(&raw, &[0u8; 64], "v1.0.0-rc.1", true, true);
    assert!(matches!(
        fetch_manifest_with_release(&draft, raw),
        Err(UpdateError::ReleaseMismatch(_))
    ));

    let signature_transport =
        MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new([0u8; 64])))]);
    assert!(matches!(
        fetch_small_asset(
            &signature_transport,
            &draft,
            SmallAssetKind::Signature,
            &CancellationToken::new()
        ),
        Err(UpdateError::ReleaseMismatch(_))
    ));
    assert!(signature_transport.requests().is_empty());
}

#[test]
fn small_asset_limits_and_signature_length_are_enforced_before_or_during_read() {
    let value = valid_manifest_value();
    let raw = serde_json::to_vec(&value).unwrap();
    let oversized_manifest =
        release_with_manifest_assets_for(&raw, &[0u8; 64], "v1.0.0-rc.1", false, true);
    let mut oversized_manifest = oversized_manifest;
    oversized_manifest.assets[0].size = 65_537;
    let transport = MockTransport::new(Vec::new());
    assert_eq!(
        fetch_small_asset(
            &transport,
            &oversized_manifest,
            SmallAssetKind::Manifest,
            &CancellationToken::new()
        )
        .err(),
        Some(UpdateError::LimitExceeded(ResponseLimit::Manifest))
    );
    assert!(transport.requests().is_empty());

    let release = release_with_manifest_assets(&raw, &[0u8; 64]);
    let transport = MockTransport::new(vec![Ok(
        HttpResponse::new(200, Cursor::new(raw.clone())).with_content_length(65_537)
    )]);
    assert_eq!(
        fetch_small_asset(
            &transport,
            &release,
            SmallAssetKind::Manifest,
            &CancellationToken::new()
        )
        .err(),
        Some(UpdateError::LimitExceeded(ResponseLimit::Manifest))
    );

    let mut wrong_signature_size = release_with_manifest_assets(&raw, &[0u8; 64]);
    wrong_signature_size.assets[1].size = 63;
    let transport = MockTransport::new(Vec::new());
    assert_eq!(
        fetch_small_asset(
            &transport,
            &wrong_signature_size,
            SmallAssetKind::Signature,
            &CancellationToken::new()
        )
        .err(),
        Some(UpdateError::InvalidSignature)
    );
    assert!(transport.requests().is_empty());

    let mut short_signature = release_with_manifest_assets(&raw, &[0u8; 64]);
    short_signature.assets[1].size = 64;
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new([0u8; 63])))]);
    assert_eq!(
        fetch_small_asset(
            &transport,
            &short_signature,
            SmallAssetKind::Signature,
            &CancellationToken::new()
        )
        .err(),
        Some(UpdateError::IncompleteResponse)
    );

    let release = release_with_manifest_assets(&raw, &[0u8; 64]);
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new([0u8; 65])))]);
    assert_eq!(
        fetch_small_asset(
            &transport,
            &release,
            SmallAssetKind::Signature,
            &CancellationToken::new()
        )
        .err(),
        Some(UpdateError::LimitExceeded(ResponseLimit::Signature))
    );
}

#[test]
fn release_list_rejects_incomplete_ambiguous_and_malformed_entries() {
    for body in [
        r#"{"tag_name":"v1.0.0","draft":false,"prerelease":false,"assets":[]}"#,
        r#"[{"tag_name":"v1.0.0","draft":false,"prerelease":false}]"#,
        r#"[{"tag_name":"","draft":false,"prerelease":false,"assets":[]}]"#,
        r#"[{"tag_name":"v1.0.0","draft":false,"prerelease":false,"assets":[{"name":"x","id":0,"size":1}]}]"#,
        r#"[{"tag_name":"v1.0.0","draft":false,"prerelease":false,"assets":[{"name":"x","id":1,"size":-1}]}]"#,
        r#"[{"tag_name":"v1.0.0","tag_name":"v1.0.1","draft":false,"prerelease":false,"assets":[]}]"#,
        r#"[{"tag_name":"v1.0.0","draft":false,"prerelease":false,"assets":[{"name":"x","id":1,"size":1,"extra":true}]}] trailing"#,
    ] {
        let transport = MockTransport::new(vec![Ok(HttpResponse::new(200, Cursor::new(body)))]);
        assert_eq!(
            fetch_releases(&transport, &CancellationToken::new()),
            Err(UpdateError::ResponseFormat)
        );
    }
}

#[test]
fn list_read_cancels_after_a_chunk_and_never_treats_zero_length_as_success() {
    let token = CancellationToken::new();
    let transport = MockTransport::new(vec![Ok(HttpResponse::new(
        200,
        CancelAfterRead {
            token: token.clone(),
            chunk: b"[".to_vec(),
            sent: false,
        },
    ))]);
    assert_eq!(
        fetch_releases(&transport, &token),
        Err(UpdateError::Cancelled)
    );
}

#[test]
fn cancellation_during_response_headers_wins_over_a_network_error() {
    struct CancelHeaders(CancellationToken);
    impl Transport for CancelHeaders {
        fn get(&self, _: &source::HttpRequest) -> Result<HttpResponse, TransportFailure> {
            self.0.cancel();
            Err(TransportFailure::Network)
        }
    }
    let cancel = CancellationToken::new();
    assert_eq!(
        fetch_releases(&CancelHeaders(cancel.clone()), &cancel),
        Err(UpdateError::Cancelled),
    );
}
