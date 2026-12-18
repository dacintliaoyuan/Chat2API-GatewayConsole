//! 应用模式来自固定参数。所有路径只从当前程序和已核实的父进程推导。
use super::{
    child,
    guard::{self, hash, pinned, protect, require, Hash, MAIN},
    process, INSTALL_MODE,
};
use crate::config::{self, DataRootMode};
use crate::instance;
use crate::updates::{
    archive, flow::BUILTIN_UPDATE_PUBLIC_KEY, replace, runtime::installed_version, ticket::Ticket,
    AttachmentKind, UpdateAttachment, UpdateVersion,
};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

mod recovery;

const PROGRAM_FILES: [&str; 4] = [MAIN, "um-gateway.exe", "ThirdParty.zip", "Readme.txt"];
const RESUME_MODE: &str = "--update-resume";
use super::process::{COMMIT_WITH_REPORT, NEED_CLEANUP, RECOVER, RECOVER_NEEDS_CLEANUP};

fn data_location(exe: &Path) -> io::Result<config::DataLocation> {
    config::resolve_data_location(exe, std::env::var_os("LOCALAPPDATA").as_deref())
        .map_err(io::Error::other)
}

fn installation_kind(exe: &Path) -> io::Result<AttachmentKind> {
    let root = exe.parent().ok_or(io::ErrorKind::InvalidInput)?;
    require(exe.file_name() == Some(MAIN.as_ref()))?;
    let uninstaller = root.join("unins000.dat");
    match data_location(exe)?.mode {
        DataRootMode::Installed => {
            pinned(&uninstaller)?;
            Ok(AttachmentKind::Installer)
        }
        DataRootMode::Portable => {
            require(
                matches!(fs::symlink_metadata(uninstaller), Err(e) if e.kind()==io::ErrorKind::NotFound),
            )?;
            require(pinned(&root.join("portable.flag"))?.metadata()?.len() == 0)?;
            Ok(AttachmentKind::Portable)
        }
    }
}

struct Snapshot(Vec<(&'static str, Hash)>);

impl Snapshot {
    fn capture(root: &Path) -> io::Result<Self> {
        let mut hashes = Vec::with_capacity(PROGRAM_FILES.len());
        for file in PROGRAM_FILES {
            hashes.push((file, guard::proof(&root.join(file))?));
        }
        Ok(Self(hashes))
    }

    fn lock_originals(&self, root: &Path) -> io::Result<Vec<File>> {
        self.0
            .iter()
            .map(|(name, expected)| {
                let mut f = pinned(&root.join(name))?;
                require(hash(&mut f)? == *expected)?;
                Ok(f)
            })
            .collect()
    }
}

fn check_parent(runner: &Path, parent: &Path) -> io::Result<()> {
    let root = guard::runner_dir(runner)?
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?;
    require(root.join(MAIN) == parent)?;
    require(guard::proof(runner)? == guard::proof(parent)?)
}

struct NoWindow;
impl instance::ExistingWindow for NoWindow {
    fn activate(&self) -> bool {
        false
    }
}

fn reserve() -> io::Result<instance::InstanceGuard> {
    instance::open_or_activate(r"Local\UM2API-Install", &NoWindow)
        .map_err(|_| io::ErrorKind::AlreadyExists.into())
}

fn verify_channel(exe: &Path, ticket: &Ticket) -> io::Result<()> {
    let config = data_location(exe)?.config_path;
    let pref = match config::update::load_for_config(&config, env!("CARGO_PKG_VERSION")) {
        config::update::UpdatePreferencesLoad::Loaded(p)
        | config::update::UpdatePreferencesLoad::Missing(p) => p,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    require(ticket.matches_channel(pref.channel()))
}

fn version() -> io::Result<UpdateVersion> {
    installed_version().map_err(io::Error::other)
}

pub enum Launch {
    Desktop(Option<&'static str>),
    Finished,
}

/// 早于普通单实例逻辑运行。外部命令行不能指定安装包、目标目录、版本或执行脚本。
pub fn entry() -> Result<Launch, &'static str> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    match first.as_deref().and_then(|s| s.to_str()) {
        Some(INSTALL_MODE | RESUME_MODE) if args.next().is_some() => Err("更新参数不受支持"),
        Some(INSTALL_MODE) => run_helper(),
        Some(RESUME_MODE) => resume(),
        _ => reserve()
            .map(|_| Launch::Desktop(None))
            .map_err(|_| "UM2API 正在更新，请等待更新完成"),
    }
}

fn resume() -> Result<Launch, &'static str> {
    // 接收确认前发现版本或进程不符时立即关管道，让仍持有备份的助手回滚。
    let handshake = (|| -> io::Result<_> {
        let exe = std::env::current_exe()?;
        let parent = process::Parent::current()?;
        let dir = guard::runner_dir(&parent.image)?.to_owned();
        require(dir.parent() == exe.parent())?;
        let held = protect(&dir)?;
        installation_kind(&exe)?;
        let runner = parent.image.clone();
        let proof = guard::proof(&runner)?;
        child::check_resume(&mut io::stdin().lock(), version()?)?;
        let signal = process::resume_ready()?;
        Ok((signal, parent, held, dir, runner, proof))
    })();
    let Ok((signal, parent, held, dir, runner, proof)) = handshake else {
        return Ok(Launch::Finished);
    };
    parent
        .wait()
        .map_err(|_| "更新助手未能退出，请稍后重新打开 UM2API")?;
    let signal = if signal == COMMIT_WITH_REPORT {
        let mut status = [0u8];
        if io::stdin().read_exact(&mut status).is_ok() && status[0] == process::COMMIT {
            process::COMMIT
        } else {
            NEED_CLEANUP
        }
    } else {
        signal
    };
    drop(parent);
    let removed = guard::remove_matching(&runner, proof).is_ok();
    let clean = removed && crate::updates::staging::remove_helper_directory(&dir, held).is_ok();
    let notice = match (signal, clean) {
        (RECOVER, true) => Some("更新未完成，已重新打开原版本。请稍后重试。"),
        (RECOVER, false) | (RECOVER_NEEDS_CLEANUP, _) => {
            Some("更新未完成，已重新打开原版本。更新临时文件或旧版备份未能全部清理。")
        }
        (NEED_CLEANUP, _) | (_, false) => {
            Some("已更新。部分临时文件或旧版备份未能清理，已保留在磁盘上。")
        }
        _ => None,
    };
    Ok(Launch::Desktop(notice))
}

struct Request {
    _lock: instance::InstanceGuard,
    _directories: Vec<std::os::windows::io::OwnedHandle>,
    parent: process::Parent,
    ticket: Ticket,
    old: Snapshot,
    target: UpdateVersion,
    asset: UpdateAttachment,
    path: PathBuf,
    file: File,
}

fn receive() -> io::Result<Request> {
    let runner = std::env::current_exe()?;
    let dir = guard::runner_dir(&runner)?;
    let directories = protect(dir)?;
    let parent = process::Parent::current()?;
    check_parent(&runner, &parent.image)?;
    let lock = reserve()?;
    let kind = installation_kind(&parent.image)?;
    let root = parent.image.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let old = Snapshot::capture(root)?;
    let ticket = Ticket::receive(&mut io::stdin().lock())?;
    verify_channel(&parent.image, &ticket)?;
    let key = BUILTIN_UPDATE_PUBLIC_KEY.ok_or(io::ErrorKind::InvalidData)?;
    let (target, asset) = ticket.authenticate(&key, version()?, kind)?;
    let path = dir.join(asset.name);
    let file = child::checked_file(&path, &asset)?;
    if kind == AttachmentKind::Installer {
        super::installer::check_version(&path, target)?;
    }
    require(process::ready()? == process::COMMIT)?;
    Ok(Request {
        _lock: lock,
        _directories: directories,
        parent,
        ticket,
        old,
        target,
        asset,
        path,
        file,
    })
}

fn run_helper() -> Result<Launch, &'static str> {
    // 提交前出错直接关闭管道，由仍在运行的原程序报告并恢复网关。
    let Ok(request) = receive() else {
        return Ok(Launch::Finished);
    };
    let Request {
        _lock,
        _directories,
        parent,
        ticket,
        old,
        target,
        asset,
        path,
        file,
    } = request;
    parent
        .wait()
        .map_err(|_| "原程序没有退出，更新未安装。请先退出 UM2API")?;
    let exe = &parent.image;
    let root = exe.parent().ok_or("无法确认安装目录")?;
    let mut recovery_clean = true;
    let updated = (|| {
        require(installation_kind(exe)? == asset.kind)?;
        verify_channel(exe, &ticket)?;
        drop(old.lock_originals(root)?);
        match asset.kind {
            AttachmentKind::Installer => {
                recovery::install(root, &path, target, &old, &mut recovery_clean)
            }
            AttachmentKind::Portable => run_portable(root, &file, target),
        }
    })();
    drop(file);
    let cleaned = guard::remove_matching(&path, *asset.sha256.as_bytes()).is_ok();
    let (gate, code) = match updated {
        Ok(Restart::Accepted(mut report, clean)) => {
            // 交接已经成功，写入清理结果失败仅使子进程提示手动检查。
            let status = if clean && cleaned {
                process::COMMIT
            } else {
                NEED_CLEANUP
            };
            let _ = report.write_all(&[status]);
            return Ok(Launch::Finished);
        }
        Err(_) => {
            let _verified = old
                .lock_originals(root)
                .map_err(|_| match asset.kind {
                    AttachmentKind::Installer => {
                        "更新未完成，无法确认原版程序是否完整。请保留安装目录上一级的 .um2api-install- 开头的备份目录，从 GitHub Releases 重新下载安装包。"
                    }
                    AttachmentKind::Portable => {
                        "更新未完成，无法确认原版程序是否完整。请保留原文件夹及 data 目录，将便携包解压到另一个目录。"
                    }
                })?;
            let current = version().map_err(|_| "无法确认原版本")?;
            let original =
                process::ChildGate::start(exe, RESUME_MODE, child::resume_packet(current))
                    .map_err(|_| "更新未完成。原版本已保留，请重新打开应用")?;
            let code = if recovery_clean && cleaned {
                RECOVER
            } else {
                RECOVER_NEEDS_CLEANUP
            };
            (original, code)
        }
    };
    gate.commit(code)
        .map_err(|_| "重启交接中断，请重新打开应用确认版本")?;
    Ok(Launch::Finished)
}

enum Restart {
    Accepted(std::process::ChildStdin, bool),
}

fn run_portable(root: &Path, file: &File, target: UpdateVersion) -> io::Result<Restart> {
    let dir = guard::PrivateDir::new(root.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let staged = archive::extract_portable_archive_from_file(file, dir.path(), || false)
        .map_err(io::Error::other)?;
    let proof = child::PortableProof::from_archive(file)?;
    let outcome = (|| {
        drop(proof.lock_matches(&staged)?);
        let mut swap = replace::begin(root, &staged, || false).map_err(io::Error::other)?;
        let verified = proof.lock_matches(root)?;
        let gate =
            process::ChildGate::start(&root.join(MAIN), RESUME_MODE, child::resume_packet(target))?;
        let mut report = None;
        let clean = match swap.commit_after(|| {
            report = Some(
                gate.commit_with_report(COMMIT_WITH_REPORT)
                    .map_err(|_| "新版程序未确认重启".to_owned())?,
            );
            Ok(())
        }) {
            replace::CommitOutcome::Success => true,
            replace::CommitOutcome::CleanupFailed(_) => false,
            replace::CommitOutcome::StateChanged(_) => {
                return Err(io::ErrorKind::InvalidData.into())
            }
        };
        drop(verified);
        Ok((report.ok_or(io::ErrorKind::BrokenPipe)?, clean))
    })();
    let removed = proof.remove_extracted(&staged).is_ok();
    outcome.map(|(report, clean)| Restart::Accepted(report, clean && removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installation(root: &Path) -> PathBuf {
        for name in PROGRAM_FILES {
            fs::write(root.join(name), name.as_bytes()).unwrap();
        }
        root.join(MAIN)
    }

    #[test]
    fn the_installed_target_must_have_installer_metadata_and_no_portable_marker() {
        let temp = tempfile::tempdir().unwrap();
        let exe = installation(temp.path());
        assert!(installation_kind(&exe).is_err());
        fs::write(temp.path().join("unins000.dat"), b"test").unwrap();
        assert_eq!(installation_kind(&exe).unwrap(), AttachmentKind::Installer);
        fs::write(temp.path().join("portable.flag"), b"").unwrap();
        assert!(installation_kind(&exe).is_err());
        fs::remove_file(temp.path().join("unins000.dat")).unwrap();
        assert_eq!(installation_kind(&exe).unwrap(), AttachmentKind::Portable);
        fs::write(temp.path().join("portable.flag"), b"bad").unwrap();
        assert!(installation_kind(&exe).is_err());
    }

    #[test]
    fn a_partial_restore_must_not_relaunch_a_mixed_version() {
        let temp = tempfile::tempdir().unwrap();
        installation(temp.path());
        let old = Snapshot::capture(temp.path()).unwrap();
        assert!(old.lock_originals(temp.path()).is_ok());
        fs::write(temp.path().join("um-gateway.exe"), b"changed").unwrap();
        assert!(old.lock_originals(temp.path()).is_err());
    }

    #[test]
    fn a_runner_path_must_be_directly_under_the_parent_installation() {
        let temp = tempfile::tempdir().unwrap();
        let exe = installation(temp.path());
        let other = tempfile::tempdir().unwrap();
        let dir = guard::PrivateDir::new(other.path()).unwrap();
        let runner = dir.path().join(guard::RUNNER);
        fs::copy(&exe, &runner).unwrap();
        assert!(check_parent(&runner, &exe).is_err());
        let dir = guard::PrivateDir::new(temp.path()).unwrap();
        let runner = dir.path().join(guard::RUNNER);
        fs::copy(&exe, &runner).unwrap();
        assert!(check_parent(&runner, &exe).is_ok());
        fs::write(&runner, b"altered").unwrap();
        assert!(check_parent(&runner, &exe).is_err());
    }
}
