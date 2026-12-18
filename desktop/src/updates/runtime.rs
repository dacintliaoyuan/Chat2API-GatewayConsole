//! 安装版与便携版共用的更新入口，文件与网络操作均在调用者的后台任务执行。
use super::flow::{
    self, CheckOutcome, DownloadFailure, FlowError, UpdateCheckRequest, VerifiedUpdateCandidate,
    VerifiedUpdateDownload, BUILTIN_UPDATE_PUBLIC_KEY,
};
use super::source::{self, CancellationToken, Transport, UreqTransport};
use super::{AttachmentKind, UpdateVersion};
use crate::config::{
    self,
    update::{self, CheckTrigger, UpdateChannel, UpdatePreferences, UpdatePreferencesLoad},
    DataRootMode,
};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Client {
    config: PathBuf,
    kind: AttachmentKind,
}

pub enum Change {
    Automatic(bool),
    Channel(UpdateChannel),
    Defer(UpdateVersion),
}

impl Client {
    pub fn detect(config_path: &Path) -> Result<Self, &'static str> {
        let exe = std::env::current_exe().map_err(|_| "无法确认应用程序位置")?;
        Self::from_location(
            exe,
            config_path.to_owned(),
            std::env::var_os("LOCALAPPDATA").as_deref(),
        )
    }

    fn from_location(
        exe: PathBuf,
        config: PathBuf,
        local: Option<&OsStr>,
    ) -> Result<Self, &'static str> {
        if !exe
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.eq_ignore_ascii_case("UM2API.exe"))
        {
            return Err("请在安装版或完整解压的便携版中检查更新");
        }
        let location =
            config::resolve_data_location(&exe, local).map_err(|_| "无法确认应用安装方式")?;
        if location.config_path != config {
            return Err("应用数据位置已变化，请重启后再检查更新");
        }
        let kind = match location.mode {
            DataRootMode::Installed => AttachmentKind::Installer,
            DataRootMode::Portable => AttachmentKind::Portable,
        };
        Ok(Self { config, kind })
    }

    pub fn kind(&self) -> AttachmentKind {
        self.kind
    }

    pub fn preferences(&self) -> Result<UpdatePreferences, &'static str> {
        match update::load_for_config(&self.config, env!("CARGO_PKG_VERSION")) {
            UpdatePreferencesLoad::Missing(p) | UpdatePreferencesLoad::Loaded(p) => Ok(p),
            UpdatePreferencesLoad::Unreadable(_) => {
                Err("无法读取 updates.json，请检查应用数据目录权限")
            }
            UpdatePreferencesLoad::Corrupt(_) => {
                Err("更新偏好已损坏，已保留原文件。请备份后移走 updates.json 再试")
            }
        }
    }

    pub fn change(&self, change: Change, now: i64) -> Result<UpdatePreferences, &'static str> {
        let mut prefs = self.preferences()?;
        match change {
            Change::Automatic(on) => prefs.set_auto_check(on),
            Change::Channel(channel) => prefs.select_channel(channel),
            Change::Defer(version) => prefs
                .defer_version(&version.to_string(), now)
                .map_err(|_| "未能推迟此版本")?,
        }
        update::save_for_config(&self.config, &prefs)
            .map_err(|_| "无法保存更新偏好，请检查目录权限")?;
        Ok(prefs)
    }

    pub fn check(
        &self,
        trigger: CheckTrigger,
        cancel: &CancellationToken,
    ) -> Result<CheckOutcome, &'static str> {
        self.check_with(
            &network(cancel)?,
            trigger,
            chrono::Utc::now().timestamp(),
            cancel,
        )
    }

    fn check_with(
        &self,
        transport: &dyn Transport,
        trigger: CheckTrigger,
        now: i64,
        cancel: &CancellationToken,
    ) -> Result<CheckOutcome, &'static str> {
        let request = UpdateCheckRequest {
            current_version: installed_version()?,
            desktop_config_path: &self.config,
            // 手动检查只在偏好缺失或不可读时采用版本默认值，已保存的频道由 flow 优先读取。
            channel: match trigger {
                CheckTrigger::Manual => {
                    UpdateChannel::default_for_version(env!("CARGO_PKG_VERSION"))
                }
                CheckTrigger::Automatic => self.preferences()?.channel(),
            },
            trigger,
            now_unix: now,
            trusted_public_key: BUILTIN_UPDATE_PUBLIC_KEY.as_ref(),
        };
        flow::check_for_update(transport, &request, cancel).map_err(|e| explain(&e))
    }

    pub fn confirm_channel(&self, candidate: &VerifiedUpdateCandidate) -> Result<(), &'static str> {
        let current = Self::detect(&self.config)?;
        if current.kind != self.kind
            || self.preferences()?.channel() != candidate.selected_channel()
        {
            return Err("安装方式或更新频道已变化，请重新检查");
        }
        candidate
            .reverify(BUILTIN_UPDATE_PUBLIC_KEY.as_ref())
            .map_err(|e| explain(&e))
    }

    pub fn download(
        &self,
        candidate: &VerifiedUpdateCandidate,
        cancel: &CancellationToken,
    ) -> Result<VerifiedUpdateDownload, &'static str> {
        self.confirm_channel(candidate)?;
        let parent = self.config.parent().ok_or("无法确定下载目录")?;
        flow::download_update(
            &network(cancel)?,
            candidate,
            self.kind,
            parent,
            BUILTIN_UPDATE_PUBLIC_KEY.as_ref(),
            cancel,
        )
        .map_err(|e| explain(&e))
    }
}

pub(super) fn installed_version() -> Result<UpdateVersion, &'static str> {
    UpdateVersion::parse_installed(env!("CARGO_PKG_VERSION")).map_err(|_| "无法识别当前版本")
}

fn network(cancel: &CancellationToken) -> Result<UreqTransport, &'static str> {
    use ureq::rustls;
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .map_err(|_| "更新连接初始化失败")?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(UreqTransport::cancellable(cancel, std::sync::Arc::new(tls)))
}

fn explain(error: &FlowError) -> &'static str {
    use source::UpdateError as Origin;
    match error {
        FlowError::Download {
            cleanup_failed: true,
            ..
        }
        | FlowError::CleanupFailed
        | FlowError::Staging(super::staging::StagingError::CleanupFailed { .. }) => {
            "未能清理下载临时文件，请检查应用数据目录"
        }
        FlowError::Source(e)
        | FlowError::Download {
            reason: DownloadFailure::Source(e),
            ..
        } => match e {
            Origin::Cancelled => "已取消",
            Origin::RateLimited => "GitHub 暂时限制了访问，请稍后再试",
            Origin::Network => "无法连接 GitHub，请检查网络",
            Origin::Timeout => "连接 GitHub 超时，请稍后再试",
            Origin::EmptyReleases => "GitHub 暂无已发布的版本",
            Origin::NotFound | Origin::AssetNotFound => "未找到可下载的更新文件",
            _ => "更新来源或文件信息异常，已停止更新",
        },
        FlowError::Download {
            reason: DownloadFailure::Cancelled,
            ..
        } => "已取消",
        FlowError::Download {
            reason: DownloadFailure::Staging | DownloadFailure::Finish(_),
            ..
        }
        | FlowError::Staging(_) => "无法写入下载目录，请检查空间和权限",
        FlowError::PreferencesSave => "更新偏好保存失败，未发起自动检查",
        FlowError::TrustedKeyMissing => "此版本未配置更新验证公钥",
        FlowError::ReleaseAssetMismatch
        | FlowError::Manifest(_)
        | FlowError::Download {
            reason: DownloadFailure::Verification(_),
            ..
        } => "版本、签名或文件校验未通过，已停止更新",
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "公开后从 GitHub 匿名检查更新，需提供同一候选的验收目录"]
    fn published_preview_reaches_application() {
        let root = PathBuf::from(std::env::var_os("UM2API_RELEASE_PROOF").expect("候选目录"));
        let proof: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("acceptance.json")).unwrap()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let request = UpdateCheckRequest {
            current_version: UpdateVersion::parse(proof["previous"].as_str().unwrap()).unwrap(),
            desktop_config_path: &temp.path().join("desktop.json"),
            channel: UpdateChannel::Preview,
            trigger: CheckTrigger::Manual,
            now_unix: chrono::Utc::now().timestamp(),
            trusted_public_key: BUILTIN_UPDATE_PUBLIC_KEY.as_ref(),
        };
        let check = flow::check_for_update(&network(&cancel).unwrap(), &request, &cancel).unwrap();
        let CheckOutcome::UpdateAvailable(candidate) = check else {
            panic!("预览频道未发现已发布的新候选")
        };
        assert_eq!(
            candidate.version().to_string(),
            proof["version"].as_str().unwrap()
        );
        assert_eq!(
            candidate.manifest_json(),
            std::fs::read(root.join("updates/UM2API-update.json")).unwrap()
        );
        assert_eq!(
            candidate.signature().as_slice(),
            std::fs::read(root.join("updates/UM2API-update.json.sig")).unwrap()
        );
    }

    use crate::updates::source::{HttpRequest, HttpResponse, TransportFailure};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct NoNewRelease(AtomicUsize);

    impl Transport for NoNewRelease {
        fn get(&self, _: &HttpRequest) -> Result<HttpResponse, TransportFailure> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let releases =
                br#"[{"tag_name":"v0.0.1","draft":false,"prerelease":false,"assets":[]}]"#;
            Ok(HttpResponse::new(200, std::io::Cursor::new(releases)))
        }
    }

    fn fixture(dir: &Path, portable: bool) -> Client {
        let exe = dir.join("UM2API.exe");
        if portable {
            std::fs::write(dir.join("portable.flag"), b"").unwrap();
        }
        let data = crate::config::resolve_data_location(&exe, Some(dir.as_os_str())).unwrap();
        std::fs::create_dir_all(&data.app_data_root).unwrap();
        Client::from_location(exe, data.config_path, Some(dir.as_os_str())).unwrap()
    }

    #[test]
    fn installed_and_portable_use_their_own_config_and_package() {
        let dir = tempfile::tempdir().unwrap();
        let app = fixture(dir.path(), false);
        assert_eq!(app.kind(), AttachmentKind::Installer);
        assert!(!app.config.starts_with(dir.path().join("data")));
        assert!(Client::from_location(
            dir.path().join("um-desktop.exe"),
            app.config.clone(),
            Some(dir.path().as_os_str())
        )
        .is_err());
        let portable = fixture(dir.path(), true);
        assert_eq!(portable.kind(), AttachmentKind::Portable);
        assert!(portable.config.starts_with(dir.path().join("data")));
        assert_ne!(portable.config, app.config);
        assert!(Client::from_location(
            dir.path().join("UM2API.exe"),
            app.config.clone(),
            Some(dir.path().as_os_str())
        )
        .is_err());
    }

    #[test]
    fn a_valid_empty_release_list_means_no_update_but_a_broken_response_does_not() {
        struct Reply(&'static [u8]);
        impl Transport for Reply {
            fn get(&self, _: &HttpRequest) -> Result<HttpResponse, TransportFailure> {
                Ok(HttpResponse::new(200, std::io::Cursor::new(self.0)))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let client = fixture(dir.path(), true);
        let cancel = CancellationToken::new();
        let check = |body: &'static [u8], trigger| {
            client.check_with(&Reply(body), trigger, 1_800_000_000, &cancel)
        };
        for trigger in [CheckTrigger::Manual, CheckTrigger::Automatic] {
            assert!(matches!(
                check(b"[]", trigger),
                Ok(CheckOutcome::NoUpdate { current_version })
                    if current_version == installed_version().unwrap()
            ));
        }
        for malformed in [b"".as_slice(), b"{}", b"[{}]"] {
            assert!(check(malformed, CheckTrigger::Manual).is_err());
        }
        cancel.cancel();
        assert!(check(b"[]", CheckTrigger::Manual).is_err());
    }

    #[test]
    fn automatic_and_manual_checks_respect_the_saved_choice_and_budget() {
        let dir = tempfile::tempdir().unwrap();
        let client = fixture(dir.path(), true);
        let transport = NoNewRelease(AtomicUsize::new(0));
        let token = CancellationToken::new();
        let now = 1_800_000_000;
        let prefs = client
            .change(Change::Channel(UpdateChannel::Stable), now)
            .unwrap();
        assert_eq!(prefs.channel(), UpdateChannel::Stable);
        let run = |trigger| client.check_with(&transport, trigger, now, &token);
        assert!(matches!(
            run(CheckTrigger::Automatic),
            Ok(CheckOutcome::NoUpdate { .. })
        ));
        assert!(matches!(
            run(CheckTrigger::Automatic),
            Ok(CheckOutcome::Skipped(_))
        ));
        let prefs = client.change(Change::Automatic(false), now).unwrap();
        assert!(!prefs.auto_check_enabled());
        assert_eq!(prefs.last_auto_check_at(), Some(now));
        assert!(matches!(
            run(CheckTrigger::Automatic),
            Ok(CheckOutcome::Skipped(_))
        ));
        assert!(matches!(
            run(CheckTrigger::Manual),
            Ok(CheckOutcome::NoUpdate { .. })
        ));
        assert_eq!(transport.0.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn manual_checks_still_query_releases_with_damaged_or_unreadable_preferences() {
        for directory in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let client = fixture(dir.path(), true);
            let p = update::preferences_path(&client.config).unwrap();
            if directory {
                std::fs::create_dir(&p).unwrap();
            } else {
                std::fs::write(&p, b"{").unwrap();
            }
            let transport = NoNewRelease(AtomicUsize::new(0));
            let cancel = CancellationToken::new();
            let check = |trigger| client.check_with(&transport, trigger, 1_800_000_000, &cancel);
            assert!(client.preferences().is_err());
            assert!(check(CheckTrigger::Automatic).is_err());
            assert_eq!(transport.0.load(Ordering::Relaxed), 0);
            assert!(matches!(
                check(CheckTrigger::Manual),
                Ok(CheckOutcome::NoUpdate { .. })
            ));
            assert_eq!(transport.0.load(Ordering::Relaxed), 1);
            assert!(client
                .change(Change::Automatic(true), 1_800_000_000)
                .is_err());
            if directory {
                assert!(p.is_dir());
                assert_eq!(std::fs::read_dir(&p).unwrap().count(), 0);
            } else {
                assert_eq!(std::fs::read(p).unwrap(), b"{");
            }
        }
    }

    #[test]
    fn corrupt_preferences_never_start_automatic_requests_or_get_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let client = fixture(dir.path(), true);
        let p = update::preferences_path(&client.config).unwrap();
        std::fs::write(&p, b"{").unwrap();
        let transport = NoNewRelease(AtomicUsize::new(0));
        assert!(client
            .change(Change::Automatic(true), 1_800_000_000)
            .is_err());
        assert!(client
            .check_with(
                &transport,
                CheckTrigger::Automatic,
                1_800_000_000,
                &CancellationToken::new()
            )
            .is_err());
        assert_eq!(transport.0.load(Ordering::Relaxed), 0);
        assert_eq!(std::fs::read(p).unwrap(), b"{");
    }

    #[test]
    fn cancellation_after_cleanup_failure_is_not_reported_as_clean() {
        let error = FlowError::Download {
            reason: DownloadFailure::Cancelled,
            cleanup_failed: true,
        };
        assert!(explain(&error).contains("清理"));
        assert_ne!(
            explain(&error),
            explain(&FlowError::Source(source::UpdateError::Cancelled))
        );
    }
}
