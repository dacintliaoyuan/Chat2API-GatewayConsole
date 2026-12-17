//! 更新检查与下载协调器。
//!
//! 本模块只组合清单验签、GitHub Releases 来源、偏好策略与私有暂存，不启动后台
//! 任务、不执行安装，也不信任网络或配置提供的公钥。

use std::fmt;
use std::path::Path;

use crate::config::update::{
    self, CheckDecision, CheckTrigger, UpdateChannel as PreferenceChannel, UpdatePreferencesLoad,
};

use super::source::{self, CancellationToken, Release, ReleaseAsset, Transport};
use super::staging::{self, ArtifactKind, CompletedDownload, StagingError};
use super::{
    AttachmentKind, GithubRelease, UpdateAttachment, UpdateChannel, UpdateError, UpdateVersion,
    VerifiedAttachment, VerifiedUpdateManifest,
};

/// 发行时固定的 Ed25519 公钥，不从用户配置或下载响应读取。
pub const BUILTIN_UPDATE_PUBLIC_KEY: Option<[u8; 32]> = Some(*include_bytes!("update.pub"));

/// 高层更新检查参数。`trusted_public_key` 只能来自编译期内置公钥。
#[derive(Clone, Copy)]
pub struct UpdateCheckRequest<'a> {
    pub current_version: UpdateVersion,
    pub desktop_config_path: &'a Path,
    pub channel: PreferenceChannel,
    pub trigger: CheckTrigger,
    pub now_unix: i64,
    pub trusted_public_key: Option<&'a [u8; 32]>,
}

/// 自动检查未发起时的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckSkip {
    Disabled,
    TooSoon { next_allowed_at: i64 },
    PreferencesCorrupt,
    PreferencesUnreadable,
}

/// 更新检查结果。无更新、自动提醒被推迟与来源错误彼此分开。
#[derive(Debug)]
pub enum CheckOutcome {
    Skipped(CheckSkip),
    NoUpdate { current_version: UpdateVersion },
    Deferred { version: UpdateVersion },
    UpdateAvailable(VerifiedUpdateCandidate),
}

/// 已通过签名与发布绑定校验的更新候选。
#[derive(Clone, PartialEq, Eq)]
pub struct VerifiedUpdateCandidate {
    release: Release,
    manifest: VerifiedUpdateManifest,
    manifest_json: Vec<u8>,
    signature: [u8; 64],
    current_version: UpdateVersion,
    channel: PreferenceChannel,
}

impl VerifiedUpdateCandidate {
    pub(crate) fn selected_channel(&self) -> PreferenceChannel {
        self.channel
    }

    pub fn version(&self) -> UpdateVersion {
        self.manifest.version
    }

    pub fn notes(&self) -> &str {
        &self.manifest.notes
    }

    pub fn attachment(&self, kind: AttachmentKind) -> &UpdateAttachment {
        self.manifest.select_attachment(kind)
    }

    pub fn manifest(&self) -> &VerifiedUpdateManifest {
        &self.manifest
    }

    pub fn manifest_json(&self) -> &[u8] {
        &self.manifest_json
    }

    pub fn signature(&self) -> &[u8; 64] {
        &self.signature
    }

    pub fn release(&self) -> &Release {
        &self.release
    }

    /// 应用前重新核验原始清单字节、签名与发布绑定。
    pub fn reverify(&self, trusted_public_key: Option<&[u8; 32]>) -> Result<(), FlowError> {
        let public_key = trusted_public_key.ok_or(FlowError::TrustedKeyMissing)?;
        let release = github_release(&self.release);
        let manifest = super::verify_selected_update(
            public_key,
            self.current_version,
            release_channel(self.channel),
            &release,
            &self.manifest_json,
            &self.signature,
        )
        .map_err(FlowError::Manifest)?;
        if manifest != self.manifest {
            return Err(FlowError::Manifest(UpdateError::ReleaseMismatch));
        }
        Ok(())
    }
}

impl fmt::Debug for VerifiedUpdateCandidate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VerifiedUpdateCandidate")
            .field("version", &self.version())
            .field("installer_size", &self.manifest.installer.size)
            .field("portable_size", &self.manifest.portable.size)
            .finish_non_exhaustive()
    }
}

/// 下载失败原因。
pub enum DownloadFailure {
    Cancelled,
    Source(source::UpdateError),
    Verification(UpdateError),
    Staging,
    Finish(StagingError),
}

impl fmt::Display for DownloadFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("下载已取消"),
            Self::Source(error) => write!(formatter, "来源失败：{error}"),
            Self::Verification(error) => write!(formatter, "校验失败：{error}"),
            Self::Staging => formatter.write_str("暂存写入失败"),
            Self::Finish(error) => write!(formatter, "完成暂存失败：{}", staging_kind(error)),
        }
    }
}

impl fmt::Debug for DownloadFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("Cancelled"),
            Self::Source(error) => write!(formatter, "Source({error:?})"),
            Self::Verification(error) => write!(formatter, "Verification({error:?})"),
            Self::Staging => formatter.write_str("Staging"),
            Self::Finish(error) => write!(formatter, "Finish({})", staging_kind(error)),
        }
    }
}

/// 更新流程错误。`Display` 与 `Debug` 都不包含 URL、响应体、查询参数或凭据。
pub enum FlowError {
    TrustedKeyMissing,
    PreferencesSave,
    Source(source::UpdateError),
    Manifest(UpdateError),
    ReleaseAssetMismatch,
    Staging(StagingError),
    Download {
        reason: DownloadFailure,
        cleanup_failed: bool,
    },
    CleanupFailed,
}

impl fmt::Display for FlowError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TrustedKeyMissing => {
                formatter.write_str("缺少可信的更新公钥，已禁用更新检查、下载与安装")
            }
            Self::PreferencesSave => formatter.write_str("无法保存自动更新检查时间"),
            Self::Source(error) => write!(formatter, "更新来源失败：{error}"),
            Self::Manifest(error) => write!(formatter, "更新清单校验失败：{error}"),
            Self::ReleaseAssetMismatch => formatter.write_str("更新附件与清单元数据不一致"),
            Self::Staging(error) => write!(formatter, "暂存下载失败：{}", staging_kind(error)),
            Self::Download {
                reason,
                cleanup_failed,
            } => {
                write!(formatter, "更新下载失败：{reason}")?;
                if *cleanup_failed {
                    formatter.write_str("；暂存清理失败")?;
                }
                Ok(())
            }
            Self::CleanupFailed => formatter.write_str("暂存清理失败"),
        }
    }
}

impl fmt::Debug for FlowError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TrustedKeyMissing => formatter.write_str("TrustedKeyMissing"),
            Self::PreferencesSave => formatter.write_str("PreferencesSave"),
            Self::Source(error) => write!(formatter, "Source({error:?})"),
            Self::Manifest(error) => write!(formatter, "Manifest({error:?})"),
            Self::ReleaseAssetMismatch => formatter.write_str("ReleaseAssetMismatch"),
            Self::Staging(error) => write!(formatter, "Staging({})", staging_kind(error)),
            Self::Download {
                reason,
                cleanup_failed,
            } => formatter
                .debug_struct("Download")
                .field("reason", reason)
                .field("cleanup_failed", cleanup_failed)
                .finish(),
            Self::CleanupFailed => formatter.write_str("CleanupFailed"),
        }
    }
}

impl std::error::Error for FlowError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Source(error) => Some(error),
            Self::Manifest(error) => Some(error),
            Self::Staging(error) => Some(error),
            _ => None,
        }
    }
}

/// 已成功完成暂存并校验的下载对象。
pub struct VerifiedUpdateDownload {
    candidate: VerifiedUpdateCandidate,
    attachment: VerifiedAttachment,
    download: CompletedDownload,
}

impl VerifiedUpdateDownload {
    pub fn path(&self) -> &Path {
        self.download.path()
    }

    pub fn len(&self) -> u64 {
        self.download.len()
    }

    pub fn is_empty(&self) -> bool {
        self.download.is_empty()
    }

    pub fn kind(&self) -> AttachmentKind {
        self.attachment.kind
    }

    pub fn attachment(&self) -> &VerifiedAttachment {
        &self.attachment
    }

    pub fn candidate(&self) -> &VerifiedUpdateCandidate {
        &self.candidate
    }

    pub fn cleanup(self) -> Result<(), FlowError> {
        self.download
            .cleanup()
            .map_err(|_| FlowError::CleanupFailed)
    }
}

impl fmt::Debug for VerifiedUpdateDownload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VerifiedUpdateDownload")
            .field("kind", &self.attachment.kind)
            .field("len", &self.download.len())
            .field("version", &self.candidate.version())
            .finish_non_exhaustive()
    }
}

/// 按显式传入的版本、配置路径、频道偏好、触发方式与时间检查更新。
pub fn check_for_update(
    transport: &dyn Transport,
    request: &UpdateCheckRequest<'_>,
    cancel: &CancellationToken,
) -> Result<CheckOutcome, FlowError> {
    let public_key = request
        .trusted_public_key
        .ok_or(FlowError::TrustedKeyMissing)?;
    if cancel.is_cancelled() {
        return Err(FlowError::Source(source::UpdateError::Cancelled));
    }

    let installed_version = request.current_version.to_string();
    let load = update::load_for_config(request.desktop_config_path, &installed_version);
    match update::decide_check(&load, request.trigger, request.now_unix) {
        CheckDecision::Allowed => {}
        CheckDecision::Disabled => return Ok(CheckOutcome::Skipped(CheckSkip::Disabled)),
        CheckDecision::TooSoon { next_allowed_at } => {
            return Ok(CheckOutcome::Skipped(CheckSkip::TooSoon {
                next_allowed_at,
            }));
        }
        CheckDecision::PreferencesCorrupt(_) => {
            return Ok(CheckOutcome::Skipped(CheckSkip::PreferencesCorrupt));
        }
        CheckDecision::PreferencesUnreadable(_) => {
            return Ok(CheckOutcome::Skipped(CheckSkip::PreferencesUnreadable));
        }
    }

    let effective_channel = match &load {
        UpdatePreferencesLoad::Loaded(preferences) => preferences.channel(),
        UpdatePreferencesLoad::Missing(_)
        | UpdatePreferencesLoad::Corrupt(_)
        | UpdatePreferencesLoad::Unreadable(_) => request.channel,
    };

    if request.trigger == CheckTrigger::Automatic {
        let mut preferences = match &load {
            UpdatePreferencesLoad::Missing(preferences)
            | UpdatePreferencesLoad::Loaded(preferences) => preferences.clone(),
            UpdatePreferencesLoad::Corrupt(_) => {
                return Ok(CheckOutcome::Skipped(CheckSkip::PreferencesCorrupt));
            }
            UpdatePreferencesLoad::Unreadable(_) => {
                return Ok(CheckOutcome::Skipped(CheckSkip::PreferencesUnreadable));
            }
        };
        if matches!(load, UpdatePreferencesLoad::Missing(_)) {
            preferences.select_channel(request.channel);
        }
        preferences.record_automatic_check_attempt(request.now_unix);
        update::save_for_config(request.desktop_config_path, &preferences)
            .map_err(|_| FlowError::PreferencesSave)?;
    }

    let releases = match source::fetch_releases(transport, cancel) {
        Ok(releases) => releases,
        // 仓库没有公开版本时，GitHub 会返回有效的空数组。
        Err(source::UpdateError::EmptyReleases) => Vec::new(),
        Err(error) => return Err(FlowError::Source(error)),
    };
    let github_releases: Vec<GithubRelease> = releases.iter().map(github_release).collect();
    let channel = release_channel(effective_channel);
    let Some(preferred) =
        super::select_preferred_release(request.current_version, channel, &github_releases)
    else {
        return Ok(CheckOutcome::NoUpdate {
            current_version: request.current_version,
        });
    };
    let index = github_releases
        .iter()
        .position(|release| std::ptr::eq(release, preferred.release))
        .ok_or(FlowError::ReleaseAssetMismatch)?;
    let release = releases[index].clone();

    let manifest_json = match source::fetch_small_asset(
        transport,
        &release,
        source::SmallAssetKind::Manifest,
        cancel,
    )
    .map_err(FlowError::Source)?
    {
        source::SmallAsset::Manifest(fetched) => fetched.raw,
        source::SmallAsset::Signature(_) => {
            return Err(FlowError::Source(source::UpdateError::ResponseFormat));
        }
    };
    let signature = match source::fetch_small_asset(
        transport,
        &release,
        source::SmallAssetKind::Signature,
        cancel,
    )
    .map_err(FlowError::Source)?
    {
        source::SmallAsset::Signature(signature) => signature,
        source::SmallAsset::Manifest(_) => {
            return Err(FlowError::Source(source::UpdateError::ResponseFormat));
        }
    };

    let manifest = super::verify_selected_update(
        public_key,
        request.current_version,
        channel,
        &github_releases[index],
        &manifest_json,
        &signature,
    )
    .map_err(FlowError::Manifest)?;
    if cancel.is_cancelled() {
        return Err(FlowError::Source(source::UpdateError::Cancelled));
    }
    let candidate = VerifiedUpdateCandidate {
        release,
        manifest,
        manifest_json,
        signature,
        current_version: request.current_version,
        channel: effective_channel,
    };
    if !update::should_show_update_reminder(
        &load,
        &candidate.version().to_string(),
        request.trigger,
        request.now_unix,
    ) {
        return Ok(CheckOutcome::Deferred {
            version: candidate.version(),
        });
    }
    if cancel.is_cancelled() {
        return Err(FlowError::Source(source::UpdateError::Cancelled));
    }
    Ok(CheckOutcome::UpdateAvailable(candidate))
}

/// 对已验证候选执行显式下载，并在私有暂存目录中按块写入、校验与完成。
pub fn download_update(
    transport: &dyn Transport,
    candidate: &VerifiedUpdateCandidate,
    kind: AttachmentKind,
    staging_parent: &Path,
    trusted_public_key: Option<&[u8; 32]>,
    cancel: &CancellationToken,
) -> Result<VerifiedUpdateDownload, FlowError> {
    candidate.reverify(trusted_public_key)?;
    if cancel.is_cancelled() {
        return Err(FlowError::Download {
            reason: DownloadFailure::Cancelled,
            cleanup_failed: false,
        });
    }

    let attachment = *candidate.manifest.select_attachment(kind);
    let asset = select_release_asset(&candidate.release, &attachment)?;
    if asset.size != attachment.size {
        return Err(FlowError::Source(source::UpdateError::AssetSizeMismatch));
    }

    let mut reader =
        source::fetch_asset_reader(transport, &candidate.release, attachment.name, cancel)
            .map_err(|error| match error {
                source::UpdateError::Cancelled => FlowError::Download {
                    reason: DownloadFailure::Cancelled,
                    cleanup_failed: false,
                },
                other => FlowError::Source(other),
            })?;
    let mut staged = staging::StagedDownload::create(
        staging_parent,
        artifact_kind(kind),
        staging::MAX_ARTIFACT_BYTES,
    )
    .map_err(FlowError::Staging)?;

    let verified =
        match super::copy_and_verify_attachment(&mut reader, &mut staged, &attachment, || {
            cancel.is_cancelled()
        }) {
            Ok(verified) => verified,
            Err(error) => {
                let cleanup_failed = staged.cancel().is_err();
                return Err(FlowError::Download {
                    // Interrupted I/O alone is not evidence of a user action.
                    reason: if cancel.is_cancelled() {
                        DownloadFailure::Cancelled
                    } else {
                        classify_copy_error(error)
                    },
                    cleanup_failed,
                });
            }
        };
    let download = match staged.finish(attachment.size) {
        Ok(download) => download,
        Err(finish) => {
            let cleanup_failed = finish.cleanup.is_err();
            if cancel.is_cancelled() {
                return Err(FlowError::Download {
                    reason: DownloadFailure::Cancelled,
                    cleanup_failed,
                });
            }
            return Err(FlowError::Download {
                reason: DownloadFailure::Finish(finish.reason),
                cleanup_failed,
            });
        }
    };
    if cancel.is_cancelled() {
        let cleanup_failed = download.cleanup().is_err();
        return Err(FlowError::Download {
            reason: DownloadFailure::Cancelled,
            cleanup_failed,
        });
    }
    Ok(VerifiedUpdateDownload {
        candidate: candidate.clone(),
        attachment: verified,
        download,
    })
}

fn select_release_asset<'a>(
    release: &'a Release,
    attachment: &UpdateAttachment,
) -> Result<&'a ReleaseAsset, FlowError> {
    let mut matches = release
        .assets
        .iter()
        .filter(|asset| asset.name == attachment.name);
    let asset = matches
        .next()
        .ok_or(FlowError::Source(source::UpdateError::AssetNotFound))?;
    if matches.next().is_some() {
        return Err(FlowError::Source(source::UpdateError::AmbiguousAsset));
    }
    if asset.id == 0 {
        return Err(FlowError::Source(source::UpdateError::InvalidAssetId));
    }
    if !(1..=source::MAX_ASSET_BYTES).contains(&asset.size) {
        return Err(FlowError::Source(source::UpdateError::InvalidAssetSize));
    }
    Ok(asset)
}

fn classify_copy_error(error: UpdateError) -> DownloadFailure {
    match error {
        UpdateError::Cancelled => DownloadFailure::Cancelled,
        UpdateError::Io(io_error) => {
            if let Some(source_error) = io_error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<source::UpdateError>())
            {
                match source_error {
                    source::UpdateError::Cancelled => DownloadFailure::Cancelled,
                    other => DownloadFailure::Source(*other),
                }
            } else {
                DownloadFailure::Staging
            }
        }
        other => DownloadFailure::Verification(other),
    }
}

fn github_release(release: &Release) -> GithubRelease {
    GithubRelease {
        tag_name: release.tag_name.clone(),
        prerelease: release.prerelease,
        draft: release.draft,
    }
}

fn release_channel(channel: PreferenceChannel) -> UpdateChannel {
    match channel {
        PreferenceChannel::Stable => UpdateChannel::Stable,
        PreferenceChannel::Preview => UpdateChannel::Preview,
    }
}

fn artifact_kind(kind: AttachmentKind) -> ArtifactKind {
    match kind {
        AttachmentKind::Installer => ArtifactKind::Installer,
        AttachmentKind::Portable => ArtifactKind::Portable,
    }
}

fn staging_kind(error: &StagingError) -> &'static str {
    match error {
        StagingError::InvalidLimit => "InvalidLimit",
        StagingError::InvalidExpectedLength => "InvalidExpectedLength",
        StagingError::InvalidParent => "InvalidParent",
        StagingError::ParentUnavailable => "ParentUnavailable",
        StagingError::UnsafeParent => "UnsafeParent",
        StagingError::UnsafeDirectory => "UnsafeDirectory",
        StagingError::CollisionExhausted => "CollisionExhausted",
        StagingError::ExistingTarget => "ExistingTarget",
        StagingError::SizeMismatch { .. } => "SizeMismatch",
        StagingError::HardLink => "HardLink",
        StagingError::IdentityChanged => "IdentityChanged",
        StagingError::CleanupFailed { .. } => "CleanupFailed",
        StagingError::Io(_) => "Io",
    }
}
