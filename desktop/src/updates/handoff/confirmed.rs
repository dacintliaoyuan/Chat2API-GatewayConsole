//! 将用户确认的版本与下载、网关排空和子进程交接绑定到同一份清单。
use super::{guard, process, INSTALL_MODE};
use crate::config::update::UpdateChannel;
use crate::updates::{
    apply::{
        self, GatewayDrain, InstallContext, InstallOutcome, InstallProgress, PackageStore,
        StagedPackage, UpdateIdentity,
    },
    copy_and_verify_attachment,
    flow::{VerifiedUpdateCandidate, VerifiedUpdateDownload},
    runtime::{Change, Client},
    ticket::Ticket,
    AttachmentKind, UpdateAttachment,
};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub fn confirmation(candidate: &VerifiedUpdateCandidate, kind: AttachmentKind) -> UpdateIdentity {
    UpdateIdentity::new(
        candidate.version().to_string(),
        match candidate.selected_channel() {
            UpdateChannel::Stable => apply::Channel::Stable,
            UpdateChannel::Preview => apply::Channel::Preview,
        },
        match kind {
            AttachmentKind::Installer => apply::PackageKind::Installer,
            AttachmentKind::Portable => apply::PackageKind::Portable,
        },
        candidate.attachment(kind).sha256.to_hex(),
    )
}

fn copy_staged(
    path: &Path,
    attachment: &UpdateAttachment,
    out: &mut impl io::Write,
    cancel: &AtomicBool,
) -> io::Result<()> {
    // CompletedDownload 已持有独占写入和删除权限的原始句柄。
    // 用只读句柄共享原持有者的权限；另建的助手副本会独立加锁。
    let mut source = File::open(path)?;
    crate::updates::staging::validate_handoff_file(&source)?;
    guard::require(source.metadata()?.len() == attachment.size)?;
    copy_and_verify_attachment(&mut source, out, attachment, || {
        cancel.load(Ordering::Acquire)
    })
    .map_err(io::Error::other)?;
    Ok(())
}

struct Pending {
    download: Option<VerifiedUpdateDownload>,
    cleanup_failed: bool,
}

struct Store<'a> {
    pending: &'a std::cell::RefCell<Pending>,
    client: &'a Client,
    cancel: &'a AtomicBool,
}

impl Pending {
    fn cleanup(&mut self) -> Result<(), String> {
        if let Some(download) = self.download.take() {
            self.cleanup_failed = download.cleanup().is_err();
        }
        if self.cleanup_failed {
            Err("暂存文件未能清理".into())
        } else {
            Ok(())
        }
    }
}

impl PackageStore for Store<'_> {
    fn verify(&mut self, package: &StagedPackage) -> Result<UpdateIdentity, String> {
        let hold = self.pending.borrow();
        let download = hold.download.as_ref().ok_or("下载已经结束")?;
        let candidate = download.candidate();
        self.client.confirm_channel(candidate)?;
        let kind = self.client.kind();
        let identity = confirmation(candidate, kind);
        if download.kind() != kind || package.id() != identity.digest {
            return Err("确认的更新包已变化".into());
        }
        copy_staged(
            download.path(),
            candidate.attachment(kind),
            &mut io::sink(),
            self.cancel,
        )
        .map_err(|_| "下载的文件与签名清单不一致")?;
        Ok(identity)
    }

    fn discard(&mut self, _: StagedPackage) -> Result<(), String> {
        self.pending.borrow_mut().cleanup()
    }
}

struct Clock(Instant);
impl apply::DrainWait for Clock {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
    fn wait(&mut self, remaining: Duration) {
        // 远端租约经由 Wait 请求读取，限制长流排空时的查询频率。
        std::thread::sleep(remaining.min(Duration::from_millis(150)));
    }
}

struct Preferences<'a>(&'a Client);
impl apply::UpdatePreferences for Preferences<'_> {
    fn defer(&mut self, wanted: &UpdateIdentity) -> Result<(), String> {
        let version =
            crate::updates::UpdateVersion::parse(&wanted.version).map_err(|_| "版本无效")?;
        self.0
            .change(Change::Defer(version), chrono::Utc::now().timestamp())
            .map(|_| ())
            .map_err(str::to_owned)
    }
}

// 未发出 COMMIT 时，先停止本次创建的助手，再清理两份受保护的副本。
struct Prepared {
    gate: process::ChildGate,
    artifact: guard::CopyFile,
    runner: guard::CopyFile,
    directory: guard::PrivateDir,
}

struct Helper<'a> {
    pending: &'a std::cell::RefCell<Pending>,
    client: &'a Client,
    candidate: VerifiedUpdateCandidate,
    path: PathBuf,
    prepared: Option<Prepared>,
    cancel: &'a AtomicBool,
}

impl Helper<'_> {
    fn launch(&self) -> io::Result<Prepared> {
        let exe = std::env::current_exe()?;
        let root = exe.parent().ok_or(io::ErrorKind::InvalidInput)?;
        guard::require(exe.file_name() == Some(guard::MAIN.as_ref()))?;
        let directory = guard::PrivateDir::new(root)?;
        let mut original = guard::pinned(&exe)?;
        let runner = guard::CopyFile::prepare(directory.path().join(guard::RUNNER), |file| {
            io::copy(&mut original, file).map(|_| ())
        })?;
        guard::require(runner.digest == guard::proof(&exe)?)?;
        let expected = self.candidate.attachment(self.client.kind());
        let artifact = guard::CopyFile::prepare(directory.path().join(expected.name), |out| {
            copy_staged(&self.path, expected, out, self.cancel)
        })?;
        guard::require(artifact.digest == *expected.sha256.as_bytes())?;
        let mut packet = Vec::new();
        Ticket::from_candidate(&self.candidate).send(&mut packet)?;
        guard::require(!self.cancel.load(Ordering::Acquire))?;
        let gate = process::ChildGate::start(&runner.path, INSTALL_MODE, packet)?;
        Ok(Prepared {
            gate,
            artifact,
            runner,
            directory,
        })
    }
}

impl apply::InstallHelper for Helper<'_> {
    fn prepare(&mut self) -> Result<apply::HelperTicket, String> {
        self.client.confirm_channel(&self.candidate)?;
        let prepared = self.launch().map_err(|_| "不能创建可信的更新助手")?;
        self.prepared = Some(prepared);
        Ok(apply::HelperTicket::new(
            self.candidate
                .attachment(self.client.kind())
                .sha256
                .to_hex(),
        ))
    }

    fn handoff(
        &mut self,
        ticket: apply::HelperTicket,
        package: StagedPackage,
    ) -> Result<(), (StagedPackage, String)> {
        let Some(mut prepared) = self.prepared.take() else {
            return Err((package, "助手尚未就绪".into()));
        };
        if ticket.raw() != package.id()
            || ticket.raw()
                != self
                    .candidate
                    .attachment(self.client.kind())
                    .sha256
                    .to_hex()
            || self.client.confirm_channel(&self.candidate).is_err()
            || self.cancel.load(Ordering::Acquire)
            || self.pending.borrow_mut().cleanup().is_err()
            || self.cancel.load(Ordering::Acquire)
            || prepared.gate.commit(process::COMMIT).is_err()
        {
            return Err((package, "未确认安装交接".into()));
        }
        prepared.artifact.keep();
        prepared.runner.keep();
        prepared.directory.keep();
        Ok(())
    }
}

fn finish(result: InstallOutcome, clean: bool) -> Result<(), String> {
    let (mut message, restored, cleaned) = match result {
        InstallOutcome::HandedOff { .. } => return Ok(()),
        InstallOutcome::Cancelled { .. } => ("已取消更新安装".into(), true, clean),
        InstallOutcome::Deferred { .. } => ("已推迟安装".into(), true, clean),
        InstallOutcome::Rejected { error, .. } => (error.to_string(), true, clean),
        InstallOutcome::Aborted { error, recovery } => (
            error.to_string(),
            recovery.service_restored,
            clean && recovery.package_cleaned,
        ),
    };
    if !restored {
        message.push_str("。网关尚未确认恢复，请到总览检查");
    }
    if !cleaned {
        message.push_str("。暂存文件未能全部清理");
    }
    Err(message)
}

/// 只有返回 Ok 时才能退出桌面。调用方需在后台独占本机网关的生命周期。
pub fn install_confirmed(
    client: &Client,
    download: VerifiedUpdateDownload,
    identity: UpdateIdentity,
    gateway: &mut dyn GatewayDrain,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(InstallProgress),
) -> Result<(), String> {
    let candidate = download.candidate().clone();
    let path = download.path().to_path_buf();
    let package = StagedPackage::new(download.attachment().sha256.to_hex());
    let pending = std::cell::RefCell::new(Pending {
        download: Some(download),
        cleanup_failed: false,
    });
    let mut packages = Store {
        pending: &pending,
        client,
        cancel,
    };
    let mut helper = Helper {
        pending: &pending,
        client,
        candidate,
        path,
        prepared: None,
        cancel,
    };
    let result = apply::install(
        &mut InstallContext {
            gateway,
            packages: &mut packages,
            helper: &mut helper,
            cancel,
            preferences: &mut Preferences(client),
            wait: &mut Clock(Instant::now()),
            drain_deadline: Duration::from_secs(600),
        },
        package,
        apply::UserChoice::Confirm { identity },
        progress,
    );
    drop(helper);
    let cleaned = pending.into_inner().cleanup().is_ok();
    finish(result, cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::staging::{ArtifactKind, StagedDownload};
    use crate::updates::{Sha256Digest, UPDATE_PORTABLE_ASSET};
    use std::io::Write;

    fn sample() -> UpdateAttachment {
        UpdateAttachment {
            kind: AttachmentKind::Portable,
            name: UPDATE_PORTABLE_ASSET,
            size: 7,
            sha256: Sha256Digest::from_bytes(guard::hash(&mut b"payload".as_slice()).unwrap()),
        }
    }

    #[test]
    fn verified_staging_handle_can_be_read_for_install_then_explicitly_cleaned() {
        let tmp = tempfile::tempdir().unwrap();
        let mut stage = StagedDownload::create(tmp.path(), ArtifactKind::Portable, 7).unwrap();
        stage.write_all(b"payload").unwrap();
        let staged = stage.finish(7).unwrap();
        let mut out = Vec::new();
        copy_staged(staged.path(), &sample(), &mut out, &AtomicBool::new(false)).unwrap();
        assert_eq!(out, b"payload");
        assert!(copy_staged(
            staged.path(),
            &sample(),
            &mut io::sink(),
            &AtomicBool::new(true)
        )
        .is_err());
        let mut wrong = sample();
        wrong.sha256 = Sha256Digest::from_bytes([9; 32]);
        assert!(copy_staged(
            staged.path(),
            &wrong,
            &mut io::sink(),
            &AtomicBool::new(false)
        )
        .is_err());
        let p = staged.path().to_owned();
        staged.cleanup().unwrap();
        assert!(!p.exists());
    }

    #[test]
    fn partial_failures_never_claim_success_or_leak_the_download_location() {
        let result = InstallOutcome::Aborted {
            error: apply::ApplyError::new(apply::ApplyErrorKind::HandoffFailed),
            recovery: apply::Recovery {
                service_restored: false,
                package_cleaned: false,
            },
        };
        let message = finish(result, true).unwrap_err();
        assert!(message.contains("交接"));
        assert!(message.contains("网关"));
        assert!(message.contains("清理"));
        let result = InstallOutcome::Cancelled {
            package: StagedPackage::new("sample-sensitive-path"),
        };
        let message = finish(result, false).unwrap_err();
        assert!(message.contains("取消"));
        assert!(message.contains("清理"));
        assert!(!message.contains("sample-sensitive-path"));
    }
}

#[cfg(windows)]
mod gateway_adapter {
    use crate::gateway::update::UpdateDrain;
    use crate::updates::apply::{DrainLease, GatewayDrain, InstanceId};

    impl GatewayDrain for UpdateDrain<'_> {
        fn instance(&self) -> InstanceId {
            InstanceId::new(UpdateDrain::instance(self))
        }
        fn begin_drain(&mut self) -> Result<Option<DrainLease>, String> {
            UpdateDrain::begin_drain(self).map(|lease| lease.map(DrainLease::new))
        }
        fn in_flight(&mut self, lease: &DrainLease) -> Result<usize, String> {
            UpdateDrain::in_flight(self, lease.raw())
        }
        fn cancel_drain(&mut self, lease: &DrainLease) -> Result<(), String> {
            UpdateDrain::cancel_drain(self, lease.raw())
        }
        fn stop(&mut self, lease: &DrainLease) -> Result<(), String> {
            UpdateDrain::stop(self, lease.raw())
        }
        fn restore(&mut self) -> Result<(), String> {
            UpdateDrain::restore(self)
        }
    }
}
