//! 安装交接只接受已核实的父进程。父进程句柄避免 PID 重用。
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use windows::core::PWSTR;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

pub(super) struct Parent {
    handle: OwnedHandle,
    pub(super) image: PathBuf,
}

impl Parent {
    pub(super) fn current() -> io::Result<Self> {
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: 只读进程快照。成功创建的两个句柄各自交给一个 OwnedHandle。
        unsafe {
            let snapshot =
                CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(io::Error::other)?;
            let _owned = OwnedHandle::from_raw_handle(snapshot.0);
            Process32FirstW(snapshot, &mut entry).map_err(io::Error::other)?;
            while entry.th32ProcessID != std::process::id() {
                Process32NextW(snapshot, &mut entry).map_err(io::Error::other)?;
            }
            let h = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                entry.th32ParentProcessID,
            )
            .map_err(io::Error::other)?;
            let handle = OwnedHandle::from_raw_handle(h.0);
            let mut buffer = vec![0u16; 32768];
            let mut size = buffer.len() as u32;
            QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_FORMAT(0),
                PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
            .map_err(io::Error::other)?;
            let image = OsString::from_wide(&buffer[..size as usize]).into();
            Ok(Self { handle, image })
        }
    }

    pub(super) fn wait(&self) -> io::Result<()> {
        // SAFETY: 整个等待期间 self 持有此进程句柄。
        if unsafe { WaitForSingleObject(HANDLE(self.handle.as_raw_handle()), 60_000) }
            != WAIT_OBJECT_0
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

const READY: u8 = 0x52;
pub(super) const COMMIT: u8 = 0x43;

// 文件核验和进程启动在后台执行。父方收到确认前不会退出。
// 管道关闭或超时便放弃交接，子方没有收到提交字节时绝不替换。
pub(super) struct ChildGate {
    child: Child,
    input: Option<ChildStdin>,
    committed: bool,
}

impl ChildGate {
    pub(super) fn start(image: &Path, mode: &str, packet: Vec<u8>) -> io::Result<Self> {
        let mut child = Command::new(image)
            .arg(mode)
            .current_dir(image.parent().ok_or(io::ErrorKind::InvalidInput)?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut gate = Self {
            child,
            input: None,
            committed: false,
        };
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("um2api-update-ready".into())
            .spawn(move || {
                let mut ready = [0];
                let result = input
                    .write_all(&packet)
                    .and_then(|_| input.flush())
                    .and_then(|_| output.read_exact(&mut ready))
                    .and_then(|_| {
                        if ready[0] == READY {
                            Ok(input)
                        } else {
                            Err(io::ErrorKind::InvalidData.into())
                        }
                    });
                let _ = tx.send(result);
            })?;
        gate.input = Some(match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(result) => result?,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        });
        if let Some(status) = gate.child.try_wait()? {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                format!("子进程在提交前已退出：{status}"),
            ));
        }
        Ok(gate)
    }

    pub(super) fn commit(self, code: u8) -> io::Result<()> {
        self.commit_with_report(code).map(drop)
    }

    // 便携版先交接，再删除旧备份。仅保留通向同一子进程的结果管道。
    pub(super) fn commit_with_report(mut self, code: u8) -> io::Result<ChildStdin> {
        if let Some(status) = self.child.try_wait()? {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                format!("子进程在提交前已退出：{status}"),
            ));
        }
        let mut input = self.input.take().ok_or(io::ErrorKind::BrokenPipe)?;
        input.write_all(&[code])?;
        input.flush()?;
        self.committed = true;
        Ok(input)
    }
}

impl Drop for ChildGate {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        self.input.take();
        // 只终止刚由本次交接创建且未提交的子进程，绝不按名称终止进程。
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

pub(super) const RECOVER: u8 = b'B';
pub(super) const RECOVER_NEEDS_CLEANUP: u8 = b'K';
pub(super) const NEED_CLEANUP: u8 = b'L';
pub(super) const COMMIT_WITH_REPORT: u8 = b'P';

// 旧进程只可让安装助手提交。重启的程序还须区分回滚、清理提示和便携版交接。
fn resume_with(input: &mut impl Read, output: &mut impl Write) -> io::Result<u8> {
    match exchange(input, output)? {
        code @ (COMMIT | RECOVER | RECOVER_NEEDS_CLEANUP | NEED_CLEANUP | COMMIT_WITH_REPORT) => {
            Ok(code)
        }
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

pub(super) fn resume_ready() -> io::Result<u8> {
    resume_with(&mut io::stdin().lock(), &mut io::stdout().lock())
}

fn ready_with(input: &mut impl Read, output: &mut impl Write) -> io::Result<u8> {
    match exchange(input, output)? {
        COMMIT => Ok(COMMIT),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn exchange(input: &mut impl Read, output: &mut impl Write) -> io::Result<u8> {
    output.write_all(&[READY])?;
    output.flush()?;
    let mut command = [0];
    input.read_exact(&mut command)?;
    Ok(command[0])
}

pub(super) fn ready() -> io::Result<u8> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    ready_with(&mut input, &mut output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::Duration;

    fn compile_synthetic_child() -> (tempfile::TempDir, PathBuf) {
        let root = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"))
            .join("um2api-s6-handoff-test");
        std::fs::create_dir_all(&root).unwrap();
        let dir = tempfile::Builder::new()
            .prefix("child-")
            .tempdir_in(&root)
            .unwrap();
        let source = dir.path().join("synthetic_child.rs");
        let exe = dir.path().join("synthetic_child.exe");
        std::fs::write(&source, include_str!("synthetic_child.rs")).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let output = Command::new(rustc)
            .arg("--edition=2021")
            .arg("-C")
            .arg("debuginfo=0")
            .arg("-o")
            .arg(&exe)
            .arg(&source)
            .output()
            .expect("编译合成测试子程序");
        assert!(
            output.status.success(),
            "编译合成测试子程序失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        (dir, exe)
    }

    fn wait_for_marker(marker: &Path) {
        for _ in 0..200 {
            if marker.exists() {
                assert_eq!(std::fs::read(marker).unwrap(), b"committed");
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("合成测试子程序未在期限内完成提交");
    }

    #[test]
    fn parent_is_bound_to_a_real_running_process_without_cli_path_input() {
        let parent = Parent::current().unwrap();
        assert!(parent.image.is_absolute());
        assert!(parent.image.is_file());
    }

    #[test]
    fn resume_handshake_accepts_only_known_outcomes_without_unlocking_the_installer() {
        for code in 0u8..=255 {
            let mut output = Vec::new();
            let result = resume_with(&mut &[code][..], &mut output);
            assert_eq!(output, [READY]);
            if matches!(code, COMMIT | b'B' | b'K' | b'L' | b'P') {
                assert_eq!(result.unwrap(), code);
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            }
            let installer = ready_with(&mut &[code][..], &mut Vec::new());
            assert_eq!(installer.is_ok(), code == COMMIT);
        }
        let eof = resume_with(&mut &[][..], &mut Vec::new()).unwrap_err();
        assert_eq!(eof.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn ready_rejects_non_commit_or_interrupted_input() {
        let mut output = Vec::new();
        let error = ready_with(&mut &[b'X'][..], &mut output).expect_err("非提交字节不得成功");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(output, vec![READY]);

        let mut output = Vec::new();
        assert_eq!(ready_with(&mut &[COMMIT][..], &mut output).unwrap(), COMMIT);
        assert_eq!(output, vec![READY]);

        let mut output = Vec::new();
        let error = ready_with(&mut &[][..], &mut output).expect_err("握手中断必须失败");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(output, vec![READY]);
    }

    #[test]
    fn synthetic_child_gate_commits_only_after_versioned_ready() {
        use super::super::child::resume_packet;

        let (_dir, exe) = compile_synthetic_child();
        let version = crate::updates::UpdateVersion::parse("1.1.0-rc.2").unwrap();
        let gate = ChildGate::start(&exe, "accept=1.1.0-rc.2", resume_packet(version)).unwrap();
        gate.commit(COMMIT).unwrap();
        wait_for_marker(&exe.with_file_name("committed.flag"));
    }

    #[test]
    fn synthetic_child_gate_rejects_version_mismatch_and_interrupted_handshakes() {
        use super::super::child::resume_packet;

        let (_dir, exe) = compile_synthetic_child();
        let version = crate::updates::UpdateVersion::parse("1.1.0-rc.2").unwrap();
        let marker = exe.with_file_name("committed.flag");

        let mismatch = ChildGate::start(&exe, "expect=1.0.0-rc.1", resume_packet(version))
            .err()
            .expect("版本不一致不得发成功");
        assert!(matches!(
            mismatch.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData | io::ErrorKind::BrokenPipe
        ));
        assert!(!marker.exists());

        assert!(ChildGate::start(&exe, "exit_before_ready", resume_packet(version)).is_err());
        assert!(!marker.exists());

        let bad_ready = ChildGate::start(&exe, "bad_ready", resume_packet(version))
            .err()
            .expect("错误就绪字节不得发成功");
        assert_eq!(bad_ready.kind(), io::ErrorKind::InvalidData);
        assert!(!marker.exists());

        let gate =
            ChildGate::start(&exe, "close_input_after_ready", resume_packet(version)).unwrap();
        let interrupted = gate.commit(COMMIT).err().expect("握手中断不得发成功");
        assert_eq!(interrupted.kind(), io::ErrorKind::BrokenPipe);
        assert!(!marker.exists());
    }
}
