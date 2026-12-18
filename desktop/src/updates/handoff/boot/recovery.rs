//! 安装版在启动确认前保留原程序。仅恢复安装包负责的固定文件，设置、用户文件和卸载器由各自的所有者管理。
use super::*;
use crate::updates::handoff::installer;

struct Backup {
    copies: Vec<guard::CopyFile>,
    marker: guard::CopyFile,
    directory: guard::PrivateDir,
}

impl Backup {
    fn create(root: &Path, old: &Snapshot) -> io::Result<Self> {
        let originals = old.lock_originals(root)?;
        let dir = guard::PrivateDir::new(root.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let mut copies = Vec::with_capacity(PROGRAM_FILES.len());
        for (mut source, (name, digest)) in originals.into_iter().zip(&old.0) {
            use std::io::Seek;
            source.rewind()?;
            let copy = guard::CopyFile::prepare(dir.path().join(name), |out| {
                io::copy(&mut source, out)?;
                Ok(())
            })?;
            require(copy.digest == *digest)?;
            copies.push(copy);
        }
        // 恢复区采用与已验证便携包相同的四个文件和空标记，标记不会移入安装目录。
        let marker = guard::CopyFile::prepare(dir.path().join("portable.flag"), |_| Ok(()))?;
        Ok(Self {
            copies,
            marker,
            directory: dir,
        })
    }

    fn cleanup(self) -> bool {
        let path = self.directory.path().to_owned();
        drop(self);
        matches!(fs::symlink_metadata(path),Err(e) if e.kind()==io::ErrorKind::NotFound)
    }

    fn preserve(mut self) {
        for file in &mut self.copies {
            file.keep();
        }
        self.marker.keep();
        self.directory.keep();
    }

    fn restore(mut self, root: &Path, old: &Snapshot, installed: &Snapshot) -> io::Result<()> {
        // 释放文件读锁以便原子移动。事务在任何移动前和移动过程中重复核对文件身份。
        for file in &mut self.copies {
            file.keep();
        }
        self.copies.clear();
        let result = (|| {
            let mut swap =
                replace::restore_installed(root, self.directory.path(), &installed.0, &old.0)
                    .map_err(io::Error::other)?;
            let _held = old.lock_originals(root)?;
            match swap.commit() {
                replace::CommitOutcome::Success => Ok(()),
                _ => Err(io::Error::other("恢复后未能完成备份清理")),
            }
        })();
        if result.is_err() {
            self.preserve();
        } else if !self.cleanup() {
            return Err(io::Error::other("原版已恢复，备份目录未能清理"));
        }
        result
    }
}

fn run_setup(root: &Path, path: &Path) -> io::Result<()> {
    let mut dest = std::ffi::OsString::from("/DIR=");
    dest.push(root);
    let status = std::process::Command::new(path)
        .current_dir(root)
        .args([
            "/SILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOCLOSEAPPLICATIONS",
            "/NORESTARTAPPLICATIONS",
        ])
        .arg(dest)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;

    require(status.success())
}

pub(super) fn install(
    root: &Path,
    path: &Path,
    target: UpdateVersion,
    old: &Snapshot,
    recovery_clean: &mut bool,
) -> io::Result<Restart> {
    let backup = Backup::create(root, old)?;
    *recovery_clean = false;
    let setup = (|| {
        run_setup(root, path)?;
        let exe = root.join(MAIN);
        require(installation_kind(&exe)? == AttachmentKind::Installer)?;
        installer::check_version(&exe, target)?;
        Snapshot::capture(root)
    })();
    let installed = match setup {
        Ok(proof) => proof,
        Err(e) => {
            // 安装器未正常结束时无法证明新文件归属。保持已确认的原件或保留离线副本。
            if old.lock_originals(root).is_err() {
                backup.preserve();
            } else {
                *recovery_clean = backup.cleanup();
            }
            return Err(e);
        }
    };
    let started = (|| -> io::Result<_> {
        let _verified = installed.lock_originals(root)?;
        let gate =
            process::ChildGate::start(&root.join(MAIN), RESUME_MODE, child::resume_packet(target))?;
        gate.commit_with_report(COMMIT_WITH_REPORT)
    })();
    match started {
        Ok(report) => Ok(Restart::Accepted(report, backup.cleanup())),
        Err(e) => {
            backup.restore(root, old, &installed)?;
            *recovery_clean = true;
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, Snapshot, Backup, Snapshot) {
        let scope = tempfile::tempdir().unwrap();
        let root = scope.path().join("安装目录");
        fs::create_dir(&root).unwrap();
        for name in PROGRAM_FILES {
            fs::write(root.join(name), format!("old {name}")).unwrap();
        }
        fs::write(root.join("unins000.dat"), b"uninstall").unwrap();
        fs::write(root.join("other.bin"), b"user data").unwrap();
        let old = Snapshot::capture(&root).unwrap();
        let backup = Backup::create(&root, &old).unwrap();
        for name in PROGRAM_FILES {
            fs::write(root.join(name), format!("new {name}")).unwrap();
        }
        let installed = Snapshot::capture(&root).unwrap();
        (scope, root, old, backup, installed)
    }

    #[test]
    fn installer_launch_failure_restores_only_the_four_original_files() {
        let (_scope, root, old, backup, installed) = fixture();
        let dir = backup.directory.path().to_owned();
        backup.restore(&root, &old, &installed).unwrap();
        old.lock_originals(&root).unwrap();
        assert!(!dir.exists());
        assert!(!root.join("portable.flag").exists());
        assert_eq!(fs::read(root.join("unins000.dat")).unwrap(), b"uninstall");
        assert_eq!(fs::read(root.join("other.bin")).unwrap(), b"user data");
    }

    #[test]
    fn changed_installed_file_prevents_restore_and_keeps_a_complete_backup() {
        let (_scope, root, old, backup, installed) = fixture();
        let dir = backup.directory.path().to_owned();
        fs::write(root.join(MAIN), b"different").unwrap();
        assert!(backup.restore(&root, &old, &installed).is_err());
        old.lock_originals(&dir).unwrap();
        assert_eq!(fs::read(root.join(MAIN)).unwrap(), b"different");
        assert_eq!(fs::read(root.join("other.bin")).unwrap(), b"user data");
    }

    #[test]
    fn changed_installation_kind_never_allows_an_installed_restore() {
        let (_scope, root, old, backup, installed) = fixture();
        let dir = backup.directory.path().to_owned();
        fs::write(root.join("portable.flag"), b"").unwrap();
        assert!(backup.restore(&root, &old, &installed).is_err());
        old.lock_originals(&dir).unwrap();
        installed.lock_originals(&root).unwrap();
    }

    #[test]
    fn restored_files_still_report_a_locked_backup_directory() {
        use std::os::windows::fs::OpenOptionsExt;

        let (_scope, root, old, backup, installed) = fixture();
        let dir = backup.directory.path().to_owned();
        let _hold = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(0x02000000)
            .open(&dir)
            .unwrap();
        let restored = backup.restore(&root, &old, &installed);
        old.lock_originals(&root).unwrap();
        assert!(dir.exists());
        assert!(restored.is_err(), "恢复后备份目录清理失败需报告");
    }

    #[test]
    fn committed_install_discards_only_its_own_private_backup() {
        let (_scope, root, _old, backup, installed) = fixture();
        let dir = backup.directory.path().to_owned();
        assert!(backup.cleanup());
        assert!(!dir.exists());
        installed.lock_originals(&root).unwrap();
    }
}
