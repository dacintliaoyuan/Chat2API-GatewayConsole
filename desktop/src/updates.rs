//! GitHub Releases 更新清单与附件校验。

pub mod apply;
pub mod archive;
pub mod flow;
#[cfg(windows)]
pub mod handoff;
pub mod replace;
pub mod runtime;
pub mod source;
pub mod staging;
mod ticket;

use std::cmp::Ordering;
use std::fmt;
use std::io::{self, Read, Write};
use std::str::FromStr;

use serde::Deserialize;

pub const UPDATE_REPOSITORY: &str = "dacintliaoyuan/UM2API";
pub const UPDATE_TARGET: &str = "windows-x86_64";
pub const UPDATE_SCHEMA: u32 = 1;
pub const UPDATE_MANIFEST_ASSET: &str = "UM2API-update.json";
pub const UPDATE_SIGNATURE_ASSET: &str = "UM2API-update.json.sig";
pub const UPDATE_SIGNATURE_PREFIX: &[u8] = b"UM2API-UPDATE-V1\0";
pub const UPDATE_INSTALLER_ASSET: &str = "UM2API-Setup-x64.exe";
pub const UPDATE_PORTABLE_ASSET: &str = "UM2API-Windows-x64.zip";
pub const MAX_UPDATE_MANIFEST_BYTES: usize = 65_536;
pub const MAX_UPDATE_NOTES_BYTES: usize = 16_384;
pub const MIN_UPDATE_ATTACHMENT_BYTES: u64 = 1;
pub const MAX_UPDATE_ATTACHMENT_BYTES: u64 = 536_870_912;
pub const UPDATE_SIGNATURE_BYTES: usize = 64;
pub const MAX_VERSION_COMPONENT: u32 = 2_147_483_647;
const COPY_BUFFER_BYTES: usize = 8 * 1024;

#[derive(Debug)]
pub enum UpdateError {
    InvalidSignature,
    ManifestTooLarge {
        actual: usize,
        max: usize,
    },
    ManifestBom,
    InvalidManifestUtf8,
    InvalidManifest(String),
    InvalidVersion,
    InvalidSha256,
    InvalidReleaseTag,
    DraftRelease,
    ReleaseMismatch,
    PrereleaseMismatch,
    ChannelRejected,
    NotNewer,
    AttachmentOutOfRange {
        size: u64,
    },
    AttachmentLengthMismatch {
        expected: u64,
        actual: u64,
    },
    AttachmentHashMismatch {
        expected: Sha256Digest,
        actual: Sha256Digest,
    },
    Cancelled,
    Io(io::Error),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSignature => formatter.write_str("更新签名无效"),
            Self::ManifestTooLarge { actual, max } => {
                write!(formatter, "更新清单过大：{actual} 字节，上限 {max} 字节")
            }
            Self::ManifestBom => formatter.write_str("更新清单不得包含 UTF-8 BOM"),
            Self::InvalidManifestUtf8 => formatter.write_str("更新清单不是有效 UTF-8"),
            Self::InvalidManifest(reason) => write!(formatter, "更新清单无效：{reason}"),
            Self::InvalidVersion => formatter.write_str("版本号无效"),
            Self::InvalidSha256 => formatter.write_str("SHA256 必须为 64 位小写十六进制"),
            Self::InvalidReleaseTag => formatter.write_str("发布标签无效"),
            Self::DraftRelease => formatter.write_str("草稿发布不可用于更新"),
            Self::ReleaseMismatch => formatter.write_str("发布标签与清单版本不一致"),
            Self::PrereleaseMismatch => formatter.write_str("发布预发布标记与版本不一致"),
            Self::ChannelRejected => formatter.write_str("当前频道不接受该发布版本"),
            Self::NotNewer => formatter.write_str("目标版本必须高于当前版本"),
            Self::AttachmentOutOfRange { size } => {
                write!(formatter, "附件大小超出允许范围：{size} 字节")
            }
            Self::AttachmentLengthMismatch { expected, actual } => {
                write!(
                    formatter,
                    "附件长度不匹配：期望 {expected} 字节，实际 {actual} 字节"
                )
            }
            Self::AttachmentHashMismatch { expected, actual } => {
                write!(
                    formatter,
                    "附件 SHA256 不匹配：期望 {expected}，实际 {actual}"
                )
            }
            Self::Cancelled => formatter.write_str("更新校验已取消"),
            Self::Io(error) => write!(formatter, "更新读写失败：{error}"),
        }
    }
}

impl std::error::Error for UpdateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sha256Digest([u8; 32]);

impl Sha256Digest {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn from_hex(hex: &str) -> Result<Self, UpdateError> {
        let bytes = hex.as_bytes();
        if bytes.len() != 64 {
            return Err(UpdateError::InvalidSha256);
        }
        let mut digest = [0u8; 32];
        for (index, pair) in bytes.chunks_exact(2).enumerate() {
            let high = decode_lower_hex(pair[0]).ok_or(UpdateError::InvalidSha256)?;
            let low = decode_lower_hex(pair[1]).ok_or(UpdateError::InvalidSha256)?;
            digest[index] = (high << 4) | low;
        }
        Ok(Self(digest))
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut output = String::with_capacity(64);
        for byte in self.0 {
            output.push(char::from(HEX[usize::from(byte >> 4)]));
            output.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
        output
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_hex())
    }
}

fn decode_lower_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PrereleaseKind {
    Preview,
    Rc,
}

impl PrereleaseKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::Rc => "rc",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Prerelease {
    kind: PrereleaseKind,
    number: u32,
}

impl Prerelease {
    pub const fn kind(self) -> PrereleaseKind {
        self.kind
    }

    pub const fn number(self) -> u32 {
        self.number
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UpdateVersion {
    major: u32,
    minor: u32,
    patch: u32,
    prerelease: Option<Prerelease>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UpdateChannel {
    Stable,
    Preview,
}

impl UpdateChannel {
    pub const fn accepts(self, version: UpdateVersion) -> bool {
        match self {
            Self::Stable => !version.is_prerelease(),
            Self::Preview => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GithubRelease {
    pub tag_name: String,
    pub prerelease: bool,
    pub draft: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreferredRelease<'a> {
    pub version: UpdateVersion,
    pub release: &'a GithubRelease,
}

impl UpdateVersion {
    /// 仅本机构建可带 SemVer 构建信息。清单和标签必须继续使用严格解析。
    pub fn parse_installed(text: &str) -> Result<Self, UpdateError> {
        let Some((version, metadata)) = text.split_once('+') else {
            return Self::parse(text);
        };
        if metadata.split('.').any(|part| {
            part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }) {
            return Err(UpdateError::InvalidVersion);
        }
        Self::parse(version)
    }

    pub fn parse(text: &str) -> Result<Self, UpdateError> {
        if text.is_empty() || !text.is_ascii() {
            return Err(UpdateError::InvalidVersion);
        }
        let (core, prerelease) = match text.split_once('-') {
            Some((core, prerelease)) => (core, Some(prerelease)),
            None => (text, None),
        };
        let mut core_parts = core.split('.');
        let major = parse_version_number(core_parts.next().ok_or(UpdateError::InvalidVersion)?)?;
        let minor = parse_version_number(core_parts.next().ok_or(UpdateError::InvalidVersion)?)?;
        let patch = parse_version_number(core_parts.next().ok_or(UpdateError::InvalidVersion)?)?;
        if core_parts.next().is_some() {
            return Err(UpdateError::InvalidVersion);
        }

        let prerelease = match prerelease {
            None => None,
            Some(prerelease) => {
                let mut parts = prerelease.split('.');
                let kind = match parts.next() {
                    Some("preview") => PrereleaseKind::Preview,
                    Some("rc") => PrereleaseKind::Rc,
                    _ => return Err(UpdateError::InvalidVersion),
                };
                let number =
                    parse_version_number(parts.next().ok_or(UpdateError::InvalidVersion)?)?;
                if parts.next().is_some() {
                    return Err(UpdateError::InvalidVersion);
                }
                Some(Prerelease { kind, number })
            }
        };

        Ok(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    pub const fn major(self) -> u32 {
        self.major
    }

    pub const fn minor(self) -> u32 {
        self.minor
    }

    pub const fn patch(self) -> u32 {
        self.patch
    }

    pub const fn is_prerelease(self) -> bool {
        self.prerelease.is_some()
    }

    pub const fn prerelease(self) -> Option<Prerelease> {
        self.prerelease
    }
}

impl FromStr for UpdateVersion {
    type Err = UpdateError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl fmt::Display for UpdateVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(prerelease) = self.prerelease {
            write!(
                formatter,
                "-{}.{}",
                prerelease.kind.label(),
                prerelease.number
            )?;
        }
        Ok(())
    }
}

impl Ord for UpdateVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (self.prerelease, other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(left), Some(right)) => left.cmp(&right),
            })
    }
}

impl PartialOrd for UpdateVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_version_number(text: &str) -> Result<u32, UpdateError> {
    if text.is_empty()
        || text.len() > 10
        || !text.bytes().all(|byte| byte.is_ascii_digit())
        || (text.len() > 1 && text.starts_with('0'))
    {
        return Err(UpdateError::InvalidVersion);
    }
    let mut value = 0u32;
    for byte in text.bytes() {
        value = value
            .checked_mul(10)
            .and_then(|current| current.checked_add(u32::from(byte - b'0')))
            .ok_or(UpdateError::InvalidVersion)?;
    }
    if value > MAX_VERSION_COMPONENT {
        return Err(UpdateError::InvalidVersion);
    }
    Ok(value)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttachmentKind {
    Installer,
    Portable,
}

impl AttachmentKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Installer => UPDATE_INSTALLER_ASSET,
            Self::Portable => UPDATE_PORTABLE_ASSET,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateAttachment {
    pub kind: AttachmentKind,
    pub name: &'static str,
    pub size: u64,
    pub sha256: Sha256Digest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedAttachment {
    pub kind: AttachmentKind,
    pub name: &'static str,
    pub size: u64,
    pub sha256: Sha256Digest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedUpdateManifest {
    pub version: UpdateVersion,
    pub notes: String,
    pub installer: UpdateAttachment,
    pub portable: UpdateAttachment,
}

impl VerifiedUpdateManifest {
    pub fn select_attachment(&self, kind: AttachmentKind) -> &UpdateAttachment {
        match kind {
            AttachmentKind::Installer => &self.installer,
            AttachmentKind::Portable => &self.portable,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    schema: u32,
    repository: String,
    target: String,
    version: String,
    notes: String,
    installer: RawAttachment,
    portable: RawAttachment,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAttachment {
    name: String,
    size: u64,
    sha256: String,
}

pub fn verify_update_manifest(
    public_key: &[u8; 32],
    manifest_json: &[u8],
    signature: &[u8],
) -> Result<VerifiedUpdateManifest, UpdateError> {
    if signature.len() != UPDATE_SIGNATURE_BYTES {
        return Err(UpdateError::InvalidSignature);
    }
    if manifest_json.len() > MAX_UPDATE_MANIFEST_BYTES {
        return Err(UpdateError::ManifestTooLarge {
            actual: manifest_json.len(),
            max: MAX_UPDATE_MANIFEST_BYTES,
        });
    }

    let mut message = Vec::with_capacity(UPDATE_SIGNATURE_PREFIX.len() + manifest_json.len());
    message.extend_from_slice(UPDATE_SIGNATURE_PREFIX);
    message.extend_from_slice(manifest_json);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public_key)
        .verify(&message, signature)
        .map_err(|_| UpdateError::InvalidSignature)?;

    parse_verified_manifest(manifest_json)
}

pub fn parse_release_tag(tag_name: &str) -> Result<UpdateVersion, UpdateError> {
    let version_text = tag_name
        .strip_prefix('v')
        .ok_or(UpdateError::InvalidReleaseTag)?;
    UpdateVersion::parse(version_text).map_err(|_| UpdateError::InvalidReleaseTag)
}

pub fn select_preferred_release<'a>(
    current: UpdateVersion,
    channel: UpdateChannel,
    releases: &'a [GithubRelease],
) -> Option<PreferredRelease<'a>> {
    let mut preferred: Option<PreferredRelease<'a>> = None;
    for release in releases {
        if release.draft {
            continue;
        }
        let Ok(version) = parse_release_tag(&release.tag_name) else {
            continue;
        };
        if release.prerelease != version.is_prerelease()
            || !channel.accepts(version)
            || version <= current
        {
            continue;
        }
        match preferred {
            Some(current_best) if version <= current_best.version => {}
            _ => preferred = Some(PreferredRelease { version, release }),
        }
    }
    preferred
}

pub fn verify_release_binding(
    manifest: &VerifiedUpdateManifest,
    current: UpdateVersion,
    channel: UpdateChannel,
    release: &GithubRelease,
) -> Result<(), UpdateError> {
    if release.draft {
        return Err(UpdateError::DraftRelease);
    }
    let release_version = parse_release_tag(&release.tag_name)?;
    if release_version != manifest.version {
        return Err(UpdateError::ReleaseMismatch);
    }
    if release.prerelease != manifest.version.is_prerelease() {
        return Err(UpdateError::PrereleaseMismatch);
    }
    if !channel.accepts(manifest.version) {
        return Err(UpdateError::ChannelRejected);
    }
    if manifest.version <= current {
        return Err(UpdateError::NotNewer);
    }
    Ok(())
}

pub fn verify_selected_update(
    public_key: &[u8; 32],
    current: UpdateVersion,
    channel: UpdateChannel,
    release: &GithubRelease,
    manifest_json: &[u8],
    signature: &[u8],
) -> Result<VerifiedUpdateManifest, UpdateError> {
    let manifest = verify_update_manifest(public_key, manifest_json, signature)?;
    verify_release_binding(&manifest, current, channel, release)?;
    Ok(manifest)
}

pub fn copy_and_verify_attachment<R, W, C>(
    reader: &mut R,
    writer: &mut W,
    attachment: &UpdateAttachment,
    mut is_cancelled: C,
) -> Result<VerifiedAttachment, UpdateError>
where
    R: Read + ?Sized,
    W: Write + ?Sized,
    C: FnMut() -> bool,
{
    if !(MIN_UPDATE_ATTACHMENT_BYTES..=MAX_UPDATE_ATTACHMENT_BYTES).contains(&attachment.size) {
        return Err(UpdateError::AttachmentOutOfRange {
            size: attachment.size,
        });
    }
    if is_cancelled() {
        return Err(UpdateError::Cancelled);
    }

    let mut hasher = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = [0u8; COPY_BUFFER_BYTES];
    let mut actual = 0u64;
    let mut interruptions = 0;
    loop {
        if is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        // 本次读取被系统中断时没有消耗数据。回到取消检查，避免重复写入，
        // 也避免异常的 Reader 一直中断导致死循环。
        let read = match reader.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted && interruptions < 8 => {
                interruptions += 1;
                continue;
            }
            result => result.map_err(UpdateError::Io)?,
        };
        interruptions = 0;
        if read == 0 {
            if is_cancelled() {
                return Err(UpdateError::Cancelled);
            }
            break;
        }
        if is_cancelled() {
            return Err(UpdateError::Cancelled);
        }

        let next =
            actual
                .checked_add(read as u64)
                .ok_or(UpdateError::AttachmentLengthMismatch {
                    expected: attachment.size,
                    actual: u64::MAX,
                })?;
        if next > attachment.size {
            return Err(UpdateError::AttachmentLengthMismatch {
                expected: attachment.size,
                actual: next,
            });
        }

        hasher.update(&buffer[..read]);
        writer.write_all(&buffer[..read]).map_err(UpdateError::Io)?;
        if is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        actual = next;
    }

    if is_cancelled() {
        return Err(UpdateError::Cancelled);
    }
    if actual != attachment.size {
        return Err(UpdateError::AttachmentLengthMismatch {
            expected: attachment.size,
            actual,
        });
    }

    let digest = hasher.finish();
    let mut digest_bytes = [0u8; 32];
    digest_bytes.copy_from_slice(digest.as_ref());
    let actual_sha256 = Sha256Digest::from_bytes(digest_bytes);
    if actual_sha256 != attachment.sha256 {
        return Err(UpdateError::AttachmentHashMismatch {
            expected: attachment.sha256,
            actual: actual_sha256,
        });
    }

    if is_cancelled() {
        return Err(UpdateError::Cancelled);
    }
    writer.flush().map_err(UpdateError::Io)?;
    if is_cancelled() {
        return Err(UpdateError::Cancelled);
    }

    Ok(VerifiedAttachment {
        kind: attachment.kind,
        name: attachment.name,
        size: attachment.size,
        sha256: attachment.sha256,
    })
}

pub fn verify_attachment_stream<R, C>(
    reader: &mut R,
    attachment: &UpdateAttachment,
    is_cancelled: C,
) -> Result<VerifiedAttachment, UpdateError>
where
    R: Read + ?Sized,
    C: FnMut() -> bool,
{
    let mut sink = io::sink();
    copy_and_verify_attachment(reader, &mut sink, attachment, is_cancelled)
}

fn parse_verified_manifest(manifest_json: &[u8]) -> Result<VerifiedUpdateManifest, UpdateError> {
    if manifest_json.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(UpdateError::ManifestBom);
    }
    std::str::from_utf8(manifest_json).map_err(|_| UpdateError::InvalidManifestUtf8)?;
    let raw: RawManifest = serde_json::from_slice(manifest_json)
        .map_err(|error| UpdateError::InvalidManifest(format!("JSON 格式无效：{error}")))?;

    if raw.schema != UPDATE_SCHEMA {
        return Err(UpdateError::InvalidManifest("schema 必须为 1".to_string()));
    }
    if raw.repository != UPDATE_REPOSITORY {
        return Err(UpdateError::InvalidManifest(format!(
            "repository 必须为 {UPDATE_REPOSITORY}"
        )));
    }
    if raw.target != UPDATE_TARGET {
        return Err(UpdateError::InvalidManifest(format!(
            "target 必须为 {UPDATE_TARGET}"
        )));
    }

    let version = UpdateVersion::parse(&raw.version)?;
    validate_notes(&raw.notes)?;
    let installer = validate_attachment(raw.installer, AttachmentKind::Installer)?;
    let portable = validate_attachment(raw.portable, AttachmentKind::Portable)?;

    Ok(VerifiedUpdateManifest {
        version,
        notes: raw.notes,
        installer,
        portable,
    })
}

fn validate_notes(notes: &str) -> Result<(), UpdateError> {
    if notes.len() > MAX_UPDATE_NOTES_BYTES {
        return Err(UpdateError::InvalidManifest(format!(
            "notes 超过 {MAX_UPDATE_NOTES_BYTES} 字节"
        )));
    }
    if notes.trim().is_empty() {
        return Err(UpdateError::InvalidManifest(
            "notes 去首尾空白后不能为空".to_string(),
        ));
    }
    if notes
        .bytes()
        .any(|byte| (byte < 0x20 && byte != b'\n' && byte != b'\t') || byte == 0x7F)
    {
        return Err(UpdateError::InvalidManifest(
            "notes 只允许 LF 与 TAB，禁止其余 ASCII 控制字符与 DEL".to_string(),
        ));
    }
    Ok(())
}

fn validate_attachment(
    raw: RawAttachment,
    kind: AttachmentKind,
) -> Result<UpdateAttachment, UpdateError> {
    if raw.name != kind.name() {
        return Err(UpdateError::InvalidManifest(format!(
            "{} 附件名必须为 {}",
            kind.name(),
            kind.name()
        )));
    }
    if !(MIN_UPDATE_ATTACHMENT_BYTES..=MAX_UPDATE_ATTACHMENT_BYTES).contains(&raw.size) {
        return Err(UpdateError::InvalidManifest(format!(
            "{} 大小超出允许范围",
            kind.name()
        )));
    }
    let sha256 = Sha256Digest::from_hex(&raw.sha256).map_err(|_| {
        UpdateError::InvalidManifest(format!(
            "{} 的 sha256 必须为 64 位小写十六进制",
            kind.name()
        ))
    })?;
    Ok(UpdateAttachment {
        kind,
        name: kind.name(),
        size: raw.size,
        sha256,
    })
}
