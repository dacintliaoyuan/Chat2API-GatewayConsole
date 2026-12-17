use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use um_desktop::updates::{
    copy_and_verify_attachment, parse_release_tag, select_preferred_release,
    verify_attachment_stream, verify_release_binding, verify_selected_update,
    verify_update_manifest, AttachmentKind, GithubRelease, PreferredRelease, Sha256Digest,
    UpdateAttachment, UpdateChannel, UpdateError, UpdateVersion, VerifiedAttachment,
    VerifiedUpdateManifest, MAX_UPDATE_ATTACHMENT_BYTES, MAX_UPDATE_MANIFEST_BYTES,
    MAX_UPDATE_NOTES_BYTES,
};

const VALID_INSTALLER_SHA: &str =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const VALID_PORTABLE_SHA: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

struct SyntheticSigner {
    public_key: [u8; 32],
    pkcs8: Vec<u8>,
}

static TEST_SIGNER: LazyLock<SyntheticSigner> = LazyLock::new(|| {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("generate synthetic key");
    let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("load synthetic key");
    let public_key: [u8; 32] = key_pair
        .public_key()
        .as_ref()
        .try_into()
        .expect("ed25519 public key is 32 bytes");
    SyntheticSigner {
        public_key,
        pkcs8: pkcs8.as_ref().to_vec(),
    }
});

fn sign_manifest(raw: &[u8]) -> Vec<u8> {
    let key_pair = Ed25519KeyPair::from_pkcs8(&TEST_SIGNER.pkcs8).expect("load synthetic key");
    let mut message = Vec::from(&b"UM2API-UPDATE-V1\0"[..]);
    message.extend_from_slice(raw);
    key_pair.sign(&message).as_ref().to_vec()
}

fn manifest_bytes(version: &str, notes: &str) -> Vec<u8> {
    let notes_json = serde_json::to_string(notes).expect("encode notes");
    format!(
        "{{\n  \"notes\": {notes_json},\n  \"portable\": {{\"sha256\":\"{portable_sha}\",\"size\":456,\"name\":\"UM2API-Windows-x64.zip\"}},\n  \"installer\": {{\"size\":123,\"sha256\":\"{installer_sha}\",\"name\":\"UM2API-Setup-x64.exe\"}},\n  \"version\": \"{version}\",\n  \"target\": \"windows-x86_64\",\n  \"repository\": \"dacintliaoyuan/UM2API\",\n  \"schema\": 1\n}}  \n",
        notes_json = notes_json,
        portable_sha = VALID_PORTABLE_SHA,
        installer_sha = VALID_INSTALLER_SHA,
    )
    .into_bytes()
}

fn verify_signed(raw: &[u8]) -> Result<VerifiedUpdateManifest, UpdateError> {
    let signature = sign_manifest(raw);
    verify_update_manifest(&TEST_SIGNER.public_key, raw, &signature)
}

fn release(tag_name: &str, prerelease: bool, draft: bool) -> GithubRelease {
    GithubRelease {
        tag_name: tag_name.to_string(),
        prerelease,
        draft,
    }
}

fn abc_attachment() -> UpdateAttachment {
    UpdateAttachment {
        kind: AttachmentKind::Installer,
        name: "UM2API-Setup-x64.exe",
        size: 3,
        sha256: Sha256Digest::from_hex(ABC_SHA256).expect("abc sha256"),
    }
}

struct ChunkReader {
    bytes: Vec<u8>,
    offset: usize,
    chunk_size: usize,
    reads: usize,
    max_read_buffer: usize,
    error_at_offset: Option<usize>,
    cancel_after_read: Option<(usize, Arc<AtomicBool>)>,
    cancel_on_eof: Option<Arc<AtomicBool>>,
}

impl ChunkReader {
    fn new(bytes: &[u8], chunk_size: usize) -> Self {
        Self {
            bytes: bytes.to_vec(),
            offset: 0,
            chunk_size,
            reads: 0,
            max_read_buffer: 0,
            error_at_offset: None,
            cancel_after_read: None,
            cancel_on_eof: None,
        }
    }

    fn fail_after(mut self, offset: usize) -> Self {
        self.error_at_offset = Some(offset);
        self
    }

    fn cancel_after_read(mut self, reads: usize, flag: Arc<AtomicBool>) -> Self {
        self.cancel_after_read = Some((reads, flag));
        self
    }

    fn cancel_on_eof(mut self, flag: Arc<AtomicBool>) -> Self {
        self.cancel_on_eof = Some(flag);
        self
    }
}

impl Read for ChunkReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.reads += 1;
        self.max_read_buffer = self.max_read_buffer.max(buffer.len());
        if let Some(offset) = self.error_at_offset {
            if self.offset >= offset {
                return Err(io::Error::other("synthetic read failure"));
            }
        }
        if self.offset >= self.bytes.len() {
            if let Some(flag) = &self.cancel_on_eof {
                flag.store(true, Ordering::SeqCst);
            }
            return Ok(0);
        }
        let mut count = self
            .chunk_size
            .min(buffer.len())
            .min(self.bytes.len() - self.offset);
        if let Some(offset) = self.error_at_offset {
            count = count.min(offset - self.offset);
        }
        buffer[..count].copy_from_slice(&self.bytes[self.offset..self.offset + count]);
        self.offset += count;
        if let Some((reads, flag)) = &self.cancel_after_read {
            if self.reads >= *reads {
                flag.store(true, Ordering::SeqCst);
            }
        }
        Ok(count)
    }
}

struct RecordingWriter {
    bytes: Vec<u8>,
    writes: usize,
    flush_calls: usize,
    fail_after: Option<usize>,
    fail_flush: bool,
    cancel_on_flush: Option<Arc<AtomicBool>>,
}

impl Default for RecordingWriter {
    fn default() -> Self {
        Self {
            bytes: Vec::new(),
            writes: 0,
            flush_calls: 0,
            fail_after: None,
            fail_flush: false,
            cancel_on_flush: None,
        }
    }
}

impl RecordingWriter {
    fn failing_after(offset: usize) -> Self {
        Self {
            fail_after: Some(offset),
            ..Self::default()
        }
    }

    fn failing_flush() -> Self {
        Self {
            fail_flush: true,
            ..Self::default()
        }
    }

    fn cancelling_on_flush(flag: Arc<AtomicBool>) -> Self {
        Self {
            cancel_on_flush: Some(flag),
            ..Self::default()
        }
    }
}

impl Write for RecordingWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if let Some(limit) = self.fail_after {
            if self.bytes.len() >= limit {
                return Err(io::Error::other("synthetic write failure"));
            }
        }
        self.writes += 1;
        self.bytes.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_calls += 1;
        if let Some(flag) = &self.cancel_on_flush {
            flag.store(true, Ordering::SeqCst);
        }
        if self.fail_flush {
            return Err(io::Error::other("synthetic flush failure"));
        }
        Ok(())
    }
}

#[test]
fn invalid_signature_is_rejected_before_manifest_is_parsed() {
    let raw = b"not valid json";
    let mut signature = sign_manifest(raw);
    signature[0] ^= 0x01;

    let result = verify_update_manifest(&TEST_SIGNER.public_key, raw, &signature);

    assert!(matches!(result, Err(UpdateError::InvalidSignature)));
}

#[test]
fn valid_signed_manifest_is_verified_from_raw_bytes_without_reserialization() {
    let raw = manifest_bytes("1.0.0-rc.1", "本版本更新说明");
    let signature = sign_manifest(&raw);

    let manifest = verify_update_manifest(&TEST_SIGNER.public_key, &raw, &signature)
        .expect("valid signed manifest");

    assert_eq!(
        manifest.version,
        UpdateVersion::parse("1.0.0-rc.1").expect("version")
    );
    assert_eq!(manifest.notes, "本版本更新说明");
    let installer = manifest.select_attachment(AttachmentKind::Installer);
    assert_eq!(installer.name, "UM2API-Setup-x64.exe");
    assert_eq!(installer.size, 123);
    assert_eq!(installer.sha256.to_hex(), VALID_INSTALLER_SHA);
    let portable = manifest.select_attachment(AttachmentKind::Portable);
    assert_eq!(portable.name, "UM2API-Windows-x64.zip");
    assert_eq!(portable.size, 456);
    assert_eq!(portable.sha256.to_hex(), VALID_PORTABLE_SHA);
}

#[test]
fn tampering_with_raw_manifest_bytes_invalidates_signature() {
    let raw = manifest_bytes("1.0.0-rc.1", "本版本更新说明");
    let signature = sign_manifest(&raw);
    let mut tampered = raw.clone();
    tampered.push(b' ');

    let result = verify_update_manifest(&TEST_SIGNER.public_key, &tampered, &signature);

    assert!(matches!(result, Err(UpdateError::InvalidSignature)));
}

#[test]
fn signed_bom_and_invalid_utf8_manifests_are_rejected() {
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice(&manifest_bytes("1.0.0-rc.1", "本版本更新说明"));
    assert!(matches!(verify_signed(&bom), Err(UpdateError::ManifestBom)));

    assert!(matches!(
        verify_signed(&[0xFF, 0xFE]),
        Err(UpdateError::InvalidManifestUtf8)
    ));
}

#[test]
fn manifest_rejects_unknown_duplicate_and_missing_fields() {
    let valid =
        String::from_utf8(manifest_bytes("1.0.0-rc.1", "本版本更新说明")).expect("utf8 manifest");
    let mutations = [
        valid.replacen("\"schema\": 1", "\"schema\": 1, \"extra\": true", 1),
        valid.replacen("\"schema\": 1", "\"schema\": 1, \"schema\": 1", 1),
        valid.replacen(
            "\"name\":\"UM2API-Setup-x64.exe\"",
            "\"name\":\"UM2API-Setup-x64.exe\",\"extra\":1",
            1,
        ),
        valid.replacen("\"size\":123", "\"size\":123,\"size\":123", 1),
        valid.replacen("\"target\": \"windows-x86_64\",", "", 1),
    ];

    for mutated in mutations {
        assert!(matches!(
            verify_signed(mutated.as_bytes()),
            Err(UpdateError::InvalidManifest(_))
        ));
    }
}

#[test]
fn manifest_rejects_wrong_fixed_fields_and_attachment_swap() {
    let valid =
        String::from_utf8(manifest_bytes("1.0.0-rc.1", "本版本更新说明")).expect("utf8 manifest");
    let mutations = [
        valid.replacen("\"schema\": 1", "\"schema\": 2", 1),
        valid.replacen(
            "\"repository\": \"dacintliaoyuan/UM2API\"",
            "\"repository\": \"other/UM2API\"",
            1,
        ),
        valid.replacen(
            "\"target\": \"windows-x86_64\"",
            "\"target\": \"linux-x86_64\"",
            1,
        ),
        valid.replacen(
            "\"name\":\"UM2API-Setup-x64.exe\"",
            "\"name\":\"UM2API-Windows-x64.zip\"",
            1,
        ),
        valid.replacen("\"size\":123", "\"size\":0", 1),
        valid.replacen("\"size\":456", "\"size\":536870913", 1),
        valid.replacen("\"size\":456", "\"size\":18446744073709551616", 1),
        valid.replacen(VALID_INSTALLER_SHA, &VALID_INSTALLER_SHA.to_uppercase(), 1),
    ];

    for mutated in mutations {
        assert!(matches!(
            verify_signed(mutated.as_bytes()),
            Err(UpdateError::InvalidManifest(_))
        ));
    }
}

#[test]
fn manifest_rejects_invalid_versions() {
    let invalid_versions = [
        "v1.0.0",
        "1.0",
        "1.0.0.0",
        "01.0.0",
        "1.0.01",
        "1.0.0-rc.01",
        "1.0.0-rc",
        "1.0.0-alpha.1",
        "1.0.0-rc.1.2",
        "1.0.0+meta",
        "2147483648.0.0",
        "1.0.0-rc.2147483648",
    ];

    for version in invalid_versions {
        let raw = manifest_bytes(version, "本版本更新说明");
        assert!(
            matches!(verify_signed(&raw), Err(UpdateError::InvalidVersion)),
            "{version}"
        );
    }
}

#[test]
fn manifest_notes_enforce_trim_length_and_control_character_rules() {
    let allowed = verify_signed(&manifest_bytes("1.0.0", "ok\tline\nnext")).expect("tabs and LF");
    assert_eq!(allowed.notes, "ok\tline\nnext");

    let exact = "a".repeat(MAX_UPDATE_NOTES_BYTES);
    verify_signed(&manifest_bytes("1.0.0", &exact)).expect("notes at byte limit");

    for invalid in [
        String::new(),
        " \t\n ".to_string(),
        "ok\rnext".to_string(),
        "ok\0next".to_string(),
        "ok\u{1f}next".to_string(),
        "ok\u{7f}next".to_string(),
        "a".repeat(MAX_UPDATE_NOTES_BYTES + 1),
    ] {
        assert!(
            matches!(
                verify_signed(&manifest_bytes("1.0.0", &invalid)),
                Err(UpdateError::InvalidManifest(_))
            ),
            "{invalid:?}"
        );
    }
}

#[test]
fn raw_manifest_byte_limit_is_inclusive() {
    let mut exact = manifest_bytes("1.0.0", "本版本更新说明");
    exact.resize(MAX_UPDATE_MANIFEST_BYTES, b' ');
    verify_signed(&exact).expect("manifest at byte limit");

    let mut oversized = manifest_bytes("1.0.0", "本版本更新说明");
    oversized.resize(MAX_UPDATE_MANIFEST_BYTES + 1, b' ');
    let signature = sign_manifest(&oversized);
    let result = verify_update_manifest(&TEST_SIGNER.public_key, &oversized, &signature);
    assert!(matches!(
        result,
        Err(UpdateError::ManifestTooLarge {
            actual,
            max
        }) if actual == MAX_UPDATE_MANIFEST_BYTES + 1 && max == MAX_UPDATE_MANIFEST_BYTES
    ));
}

#[test]
fn signature_must_be_exactly_64_bytes() {
    let raw = manifest_bytes("1.0.0", "本版本更新说明");
    let signature = sign_manifest(&raw);

    assert!(matches!(
        verify_update_manifest(
            &TEST_SIGNER.public_key,
            &raw,
            &signature[..signature.len() - 1]
        ),
        Err(UpdateError::InvalidSignature)
    ));

    let mut oversized = signature.clone();
    oversized.push(0);
    assert!(matches!(
        verify_update_manifest(&TEST_SIGNER.public_key, &raw, &oversized),
        Err(UpdateError::InvalidSignature)
    ));
}

#[test]
fn manifest_attachment_size_boundaries_are_inclusive() {
    let valid =
        String::from_utf8(manifest_bytes("1.0.0", "本版本更新说明")).expect("utf8 manifest");
    for size in ["1", "536870912"] {
        let raw = valid.replacen("\"size\":456", &format!("\"size\":{size}"), 1);
        let manifest = verify_signed(raw.as_bytes()).expect("boundary size");
        assert_eq!(
            manifest.select_attachment(AttachmentKind::Portable).size,
            size.parse::<u64>().unwrap()
        );
    }
}

#[test]
fn interrupted_read_resumes_without_duplicating_the_attachment() {
    struct Once(bool);
    impl Read for Once {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                Ok(0)
            } else {
                Err(io::ErrorKind::Interrupted.into())
            }
        }
    }
    let mut reader = (&b"a"[..]).chain(Once(false)).chain(&b"bc"[..]);
    let mut writer = Vec::new();
    copy_and_verify_attachment(&mut reader, &mut writer, &abc_attachment(), || false).unwrap();
    assert_eq!(writer, b"abc");
}

#[test]
fn only_the_installed_version_can_carry_build_metadata() {
    let base = "1.4.0-preview.1";
    let installed = "1.4.0-preview.1+build.7";
    assert_eq!(
        UpdateVersion::parse_installed(installed).unwrap(),
        UpdateVersion::parse(base).unwrap()
    );
    assert_eq!(
        UpdateVersion::parse_installed(base).unwrap(),
        UpdateVersion::parse(base).unwrap()
    );
    assert!(UpdateVersion::parse(installed).is_err());
    for bad in ["1.0.0+", "1.0.0+a..b", "1.0.0+a+b", "1.0.0+a/b"] {
        assert!(UpdateVersion::parse_installed(bad).is_err());
    }
}

#[test]
fn version_parser_is_strict_and_follows_semver_order() {
    let valid = [
        "0.0.0",
        "1.0.0",
        "1.2.3-preview.0",
        "1.2.3-rc.2147483647",
        "2147483647.2147483647.2147483647",
    ];
    for version in valid {
        assert_eq!(
            UpdateVersion::parse(version).expect(version).to_string(),
            version
        );
    }

    let invalid = [
        "",
        "v1.0.0",
        "1",
        "1.2",
        "1.2.3.4",
        "01.0.0",
        "1.00.0",
        "1.0.01",
        "1.0.0-rc.01",
        "1.0.0-preview.01",
        "1.0.0-rc",
        "1.0.0-rc.",
        "1.0.0-rc.-1",
        "1.0.0-alpha.1",
        "1.0.0-RC.1",
        "1.0.0+meta",
        "1.0.0-rc.1+meta",
        "2147483648.0.0",
        "1.2147483648.0",
        "1.0.2147483648",
        "1.0.0-rc.2147483648",
        "1.0.0-preview.2147483648",
    ];
    for version in invalid {
        assert!(
            matches!(
                UpdateVersion::parse(version),
                Err(UpdateError::InvalidVersion)
            ),
            "{version}"
        );
    }

    let ordered = [
        "0.9.9",
        "1.0.0-preview.1",
        "1.0.0-preview.2",
        "1.0.0-preview.10",
        "1.0.0-rc.1",
        "1.0.0-rc.2",
        "1.0.0",
        "1.0.1-preview.0",
        "1.0.1",
    ]
    .map(|version| UpdateVersion::parse(version).expect(version));
    assert!(ordered.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn release_selection_picks_highest_eligible_version_per_channel() {
    let current = UpdateVersion::parse("1.0.0-rc.1").expect("current version");
    let releases = [
        release("v9.0.0", false, true),
        release("nightly", false, false),
        release("v1.2.0", true, false),
        release("v1.1.0-preview.1", true, false),
        release("v1.0.0", false, false),
        release("v1.0.0-rc.2", true, false),
        release("v1.0.0-rc.1", true, false),
        release("v0.9.9", false, false),
        release("v1.0.1", false, false),
    ];

    let stable = select_preferred_release(current, UpdateChannel::Stable, &releases)
        .expect("stable release");
    assert_eq!(stable.version, UpdateVersion::parse("1.0.1").unwrap());
    assert_eq!(stable.release.tag_name, "v1.0.1");

    let preview = select_preferred_release(current, UpdateChannel::Preview, &releases)
        .expect("preview release");
    assert_eq!(
        preview.version,
        UpdateVersion::parse("1.1.0-preview.1").unwrap()
    );
    assert_eq!(preview.release.tag_name, "v1.1.0-preview.1");
}

#[test]
fn preview_accepts_stable_or_prerelease_but_never_same_or_older() {
    let current = UpdateVersion::parse("1.0.0-rc.1").expect("current version");
    let releases = [
        release("v1.0.0-rc.2", true, false),
        release("v1.0.0", false, false),
    ];
    let selected = select_preferred_release(current, UpdateChannel::Preview, &releases)
        .expect("stable upgrade from rc");
    assert_eq!(selected.version, UpdateVersion::parse("1.0.0").unwrap());

    let current = UpdateVersion::parse("1.0.0").expect("current version");
    let releases = [
        release("v1.0.0", false, false),
        release("v1.0.0-rc.9", true, false),
        release("v0.9.9", false, false),
    ];
    assert!(select_preferred_release(current, UpdateChannel::Stable, &releases).is_none());
    assert!(select_preferred_release(current, UpdateChannel::Preview, &releases).is_none());

    let next_preview = [release("v1.0.1-rc.1", true, false)];
    let selected =
        select_preferred_release(current, UpdateChannel::Preview, &next_preview).expect("next rc");
    assert_eq!(
        selected.version,
        UpdateVersion::parse("1.0.1-rc.1").unwrap()
    );
}

#[test]
fn release_tag_parser_requires_exact_v_prefix_and_strict_version() {
    assert_eq!(
        parse_release_tag("v1.2.3-rc.4").expect("valid tag"),
        UpdateVersion::parse("1.2.3-rc.4").unwrap()
    );
    for invalid in [
        "1.2.3",
        "V1.2.3",
        "v1.2.3+meta",
        "v01.2.3",
        "v1.2.3-rc.01",
        "v1.2.3-rc",
        "release-v1.2.3",
    ] {
        assert!(
            matches!(
                parse_release_tag(invalid),
                Err(UpdateError::InvalidReleaseTag)
            ),
            "{invalid}"
        );
    }
}

#[test]
fn github_release_summary_ignores_extra_api_fields() {
    let releases: Vec<GithubRelease> = serde_json::from_str(
        r#"[{"tag_name":"v1.2.3","prerelease":false,"draft":false,"name":"UM2API","assets":[]}]"#,
    )
    .expect("github release summary");

    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].tag_name, "v1.2.3");
    assert!(!releases[0].prerelease);
    assert!(!releases[0].draft);
}

#[test]
fn release_binding_rejects_substitution_channel_downgrade_and_draft() {
    let current = UpdateVersion::parse("1.0.0-preview.2").expect("current version");
    let rc_manifest =
        verify_signed(&manifest_bytes("1.0.0-rc.1", "本版本更新说明")).expect("rc manifest");
    let rc_release = release("v1.0.0-rc.1", true, false);
    verify_release_binding(&rc_manifest, current, UpdateChannel::Preview, &rc_release)
        .expect("matching release");

    let substituted = release("v1.0.1", false, false);
    assert!(matches!(
        verify_release_binding(&rc_manifest, current, UpdateChannel::Preview, &substituted),
        Err(UpdateError::ReleaseMismatch)
    ));

    let stable_manifest =
        verify_signed(&manifest_bytes("1.0.0", "本版本更新说明")).expect("stable manifest");
    let stable_current = UpdateVersion::parse("0.9.0").expect("stable current");
    let mismatched_flag = release("v1.0.0", true, false);
    assert!(matches!(
        verify_release_binding(
            &stable_manifest,
            stable_current,
            UpdateChannel::Stable,
            &mismatched_flag
        ),
        Err(UpdateError::PrereleaseMismatch)
    ));

    let stable_release = release("v1.0.0", false, false);
    verify_release_binding(
        &stable_manifest,
        stable_current,
        UpdateChannel::Stable,
        &stable_release,
    )
    .expect("stable release binding");
    assert!(matches!(
        verify_release_binding(&rc_manifest, current, UpdateChannel::Stable, &rc_release),
        Err(UpdateError::ChannelRejected)
    ));
    assert!(matches!(
        verify_release_binding(
            &rc_manifest,
            UpdateVersion::parse("1.0.0-rc.1").unwrap(),
            UpdateChannel::Preview,
            &rc_release
        ),
        Err(UpdateError::NotNewer)
    ));
    assert!(matches!(
        verify_release_binding(
            &rc_manifest,
            UpdateVersion::parse("1.0.0").unwrap(),
            UpdateChannel::Preview,
            &rc_release
        ),
        Err(UpdateError::NotNewer)
    ));
    let draft = release("v1.0.0-rc.1", true, true);
    assert!(matches!(
        verify_release_binding(&rc_manifest, current, UpdateChannel::Preview, &draft),
        Err(UpdateError::DraftRelease)
    ));
    let invalid_tag = release("release-v1.0.0-rc.1", true, false);
    assert!(matches!(
        verify_release_binding(&rc_manifest, current, UpdateChannel::Preview, &invalid_tag),
        Err(UpdateError::InvalidReleaseTag)
    ));
}

#[test]
fn selected_update_checks_signature_before_release_and_manifest_binding() {
    let raw = manifest_bytes("1.0.0-rc.1", "本版本更新说明");
    let signature = sign_manifest(&raw);
    let current = UpdateVersion::parse("1.0.0-preview.2").expect("current version");
    let selected = release("v1.0.0-rc.1", true, false);

    let manifest = verify_selected_update(
        &TEST_SIGNER.public_key,
        current,
        UpdateChannel::Preview,
        &selected,
        &raw,
        &signature,
    )
    .expect("selected update");
    assert_eq!(
        manifest.version,
        UpdateVersion::parse("1.0.0-rc.1").unwrap()
    );

    let mut bad_signature = signature.clone();
    bad_signature[0] ^= 0x01;
    let draft = release("v1.0.0-rc.1", true, true);
    assert!(matches!(
        verify_selected_update(
            &TEST_SIGNER.public_key,
            current,
            UpdateChannel::Preview,
            &draft,
            &raw,
            &bad_signature,
        ),
        Err(UpdateError::InvalidSignature)
    ));

    let substituted = release("v1.0.1", false, false);
    assert!(matches!(
        verify_selected_update(
            &TEST_SIGNER.public_key,
            current,
            UpdateChannel::Preview,
            &substituted,
            &raw,
            &signature,
        ),
        Err(UpdateError::ReleaseMismatch)
    ));
}

#[test]
fn preferred_release_type_exposes_selected_release_and_version() {
    let current = UpdateVersion::parse("1.0.0").expect("current version");
    let releases = [release("v1.2.3", false, false)];
    let selected: PreferredRelease<'_> =
        select_preferred_release(current, UpdateChannel::Stable, &releases)
            .expect("preferred release");
    assert_eq!(selected.version.to_string(), "1.2.3");
    assert_eq!(selected.release.tag_name, "v1.2.3");
}

#[test]
fn streaming_copy_verifies_hash_length_and_writes_small_chunks() {
    let attachment = abc_attachment();
    let mut reader = ChunkReader::new(b"abc", 1);
    let mut writer = RecordingWriter::default();

    let verified: VerifiedAttachment =
        copy_and_verify_attachment(&mut reader, &mut writer, &attachment, || false)
            .expect("verified copy");

    assert_eq!(writer.bytes, b"abc");
    assert_eq!(writer.writes, 3);
    assert_eq!(writer.flush_calls, 1);
    assert!(reader.max_read_buffer <= 8 * 1024);
    assert_eq!(verified.kind, AttachmentKind::Installer);
    assert_eq!(verified.name, "UM2API-Setup-x64.exe");
    assert_eq!(verified.size, 3);
    assert_eq!(verified.sha256.to_hex(), ABC_SHA256);
}

#[test]
fn stream_hash_verification_checks_without_a_writer() {
    let attachment = abc_attachment();
    let mut reader = ChunkReader::new(b"abc", 2);

    let verified =
        verify_attachment_stream(&mut reader, &attachment, || false).expect("verified stream");

    assert_eq!(verified.size, 3);
    assert_eq!(verified.sha256.to_hex(), ABC_SHA256);
}

#[test]
fn streaming_rejects_length_and_hash_mismatches_without_flushing() {
    let attachment = abc_attachment();

    let mut short_reader = ChunkReader::new(b"ab", 1);
    let mut short_writer = RecordingWriter::default();
    let short =
        copy_and_verify_attachment(&mut short_reader, &mut short_writer, &attachment, || false);
    assert!(matches!(
        short,
        Err(UpdateError::AttachmentLengthMismatch {
            expected: 3,
            actual: 2
        })
    ));
    assert_eq!(short_writer.flush_calls, 0);

    let mut long_reader = ChunkReader::new(b"abcd", 1);
    let mut long_writer = RecordingWriter::default();
    let long =
        copy_and_verify_attachment(&mut long_reader, &mut long_writer, &attachment, || false);
    assert!(matches!(
        long,
        Err(UpdateError::AttachmentLengthMismatch {
            expected: 3,
            actual: 4
        })
    ));
    assert_eq!(long_writer.flush_calls, 0);

    let mut wrong_reader = ChunkReader::new(b"abd", 1);
    let mut wrong_writer = RecordingWriter::default();
    let wrong =
        copy_and_verify_attachment(&mut wrong_reader, &mut wrong_writer, &attachment, || false);
    assert!(matches!(
        wrong,
        Err(UpdateError::AttachmentHashMismatch { .. })
    ));
    assert_eq!(wrong_writer.flush_calls, 0);
}

#[test]
fn streaming_propagates_read_write_errors_and_cancellation() {
    let attachment = abc_attachment();

    let mut read_failure_reader = ChunkReader::new(b"abc", 1).fail_after(1);
    let mut read_failure_writer = RecordingWriter::default();
    let read_failure = copy_and_verify_attachment(
        &mut read_failure_reader,
        &mut read_failure_writer,
        &attachment,
        || false,
    );
    assert!(matches!(read_failure, Err(UpdateError::Io(_))));
    assert_eq!(read_failure_writer.flush_calls, 0);

    let mut write_failure_reader = ChunkReader::new(b"abc", 1);
    let mut write_failure_writer = RecordingWriter::failing_after(1);
    let write_failure = copy_and_verify_attachment(
        &mut write_failure_reader,
        &mut write_failure_writer,
        &attachment,
        || false,
    );
    assert!(matches!(write_failure, Err(UpdateError::Io(_))));
    assert_eq!(write_failure_writer.flush_calls, 0);

    let pre_cancelled = Arc::new(AtomicBool::new(true));
    let mut pre_cancel_reader = ChunkReader::new(b"abc", 1);
    let mut pre_cancel_writer = RecordingWriter::default();
    let pre_cancel = copy_and_verify_attachment(
        &mut pre_cancel_reader,
        &mut pre_cancel_writer,
        &attachment,
        || pre_cancelled.load(Ordering::SeqCst),
    );
    assert!(matches!(pre_cancel, Err(UpdateError::Cancelled)));
    assert_eq!(pre_cancel_reader.reads, 0);
    assert_eq!(pre_cancel_writer.writes, 0);
    assert_eq!(pre_cancel_writer.flush_calls, 0);

    let mid_cancelled = Arc::new(AtomicBool::new(false));
    let mut mid_cancel_reader =
        ChunkReader::new(b"abc", 1).cancel_after_read(1, mid_cancelled.clone());
    let mut mid_cancel_writer = RecordingWriter::default();
    let mid_cancel = copy_and_verify_attachment(
        &mut mid_cancel_reader,
        &mut mid_cancel_writer,
        &attachment,
        || mid_cancelled.load(Ordering::SeqCst),
    );
    assert!(matches!(mid_cancel, Err(UpdateError::Cancelled)));
    assert_eq!(mid_cancel_writer.bytes, b"");
    assert_eq!(mid_cancel_writer.flush_calls, 0);

    let eof_cancelled = Arc::new(AtomicBool::new(false));
    let mut eof_cancel_reader = ChunkReader::new(b"abc", 1).cancel_on_eof(eof_cancelled.clone());
    let mut eof_cancel_writer = RecordingWriter::default();
    let eof_cancel = copy_and_verify_attachment(
        &mut eof_cancel_reader,
        &mut eof_cancel_writer,
        &attachment,
        || eof_cancelled.load(Ordering::SeqCst),
    );
    assert!(matches!(eof_cancel, Err(UpdateError::Cancelled)));
    assert_eq!(eof_cancel_writer.bytes, b"abc");
    assert_eq!(eof_cancel_writer.flush_calls, 0);
}

#[test]
fn streaming_reports_flush_errors_and_cancel_during_flush() {
    let attachment = abc_attachment();

    let mut flush_failure_reader = ChunkReader::new(b"abc", 1);
    let mut flush_failure_writer = RecordingWriter::failing_flush();
    let flush_failure = copy_and_verify_attachment(
        &mut flush_failure_reader,
        &mut flush_failure_writer,
        &attachment,
        || false,
    );
    assert!(matches!(flush_failure, Err(UpdateError::Io(_))));
    assert_eq!(flush_failure_writer.flush_calls, 1);

    let flush_cancelled = Arc::new(AtomicBool::new(false));
    let mut flush_cancel_reader = ChunkReader::new(b"abc", 1);
    let mut flush_cancel_writer = RecordingWriter::cancelling_on_flush(flush_cancelled.clone());
    let flush_cancel = copy_and_verify_attachment(
        &mut flush_cancel_reader,
        &mut flush_cancel_writer,
        &attachment,
        || flush_cancelled.load(Ordering::SeqCst),
    );
    assert!(matches!(flush_cancel, Err(UpdateError::Cancelled)));
    assert_eq!(flush_cancel_writer.flush_calls, 1);
}

#[test]
fn streaming_rejects_out_of_range_attachment_metadata_before_reading() {
    let mut reader = ChunkReader::new(b"abc", 1);
    let mut writer = RecordingWriter::default();
    let mut attachment = abc_attachment();
    attachment.size = 0;

    let result = copy_and_verify_attachment(&mut reader, &mut writer, &attachment, || false);

    assert!(matches!(
        result,
        Err(UpdateError::AttachmentOutOfRange { size: 0 })
    ));
    assert_eq!(reader.reads, 0);
    assert_eq!(writer.writes, 0);

    attachment.size = MAX_UPDATE_ATTACHMENT_BYTES + 1;
    let result = copy_and_verify_attachment(&mut reader, &mut writer, &attachment, || false);
    assert!(matches!(
        result,
        Err(UpdateError::AttachmentOutOfRange { size })
            if size == MAX_UPDATE_ATTACHMENT_BYTES + 1
    ));
    assert_eq!(reader.reads, 0);
}
