#[path = "../src/updates/staging.rs"]
mod staging;

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use staging::{ArtifactKind, CleanupError, StagedDownload, StagingError};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(label: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("desktop 目录有仓库父目录")
            .join("tmp")
            .join("update-staging-tests");
        fs::create_dir_all(&root).expect("创建工作树测试目录");
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("{label}-{}-{sequence}", std::process::id()));
        fs::create_dir(&path).expect("创建独立测试目录");
        Self { path }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn staged_download_is_written_privately_then_cleaned_on_drop() {
    let test_dir = TestDir::new("happy-path");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let sentinel = base.join("keep.txt");
    fs::write(&sentinel, b"keep").expect("写入合成哨兵文件");

    let mut download =
        StagedDownload::create(&base, ArtifactKind::Installer, 16).expect("创建暂存下载");
    download.write_all(b"setup-payload").expect("写入安装包");
    let completed = download.finish(13).expect("完成暂存下载");

    assert_eq!(
        completed.path().file_name().unwrap(),
        "UM2API-Setup-x64.exe"
    );
    assert_eq!(completed.kind(), ArtifactKind::Installer);
    assert_eq!(completed.len(), 13);
    assert!(!completed.is_empty());
    assert_eq!(fs::read(completed.path()).unwrap(), b"setup-payload");
    let stage_dir = completed.path().parent().unwrap().to_path_buf();
    assert_ne!(stage_dir, base);
    drop(completed);

    assert!(!stage_dir.exists());
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
}

fn stage_directory(base: &std::path::Path) -> PathBuf {
    let mut directories = fs::read_dir(base)
        .expect("读取合成基础目录")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("um2api-update-"))
        });
    let directory = directories.next().expect("存在暂存子目录");
    assert!(directories.next().is_none(), "只应有一个暂存子目录");
    directory
}

#[test]
fn portable_uses_the_fixed_zip_name_and_cancel_cleans_only_its_stage() {
    let test_dir = TestDir::new("portable-cancel");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let old_install = base.join("old-install");
    fs::create_dir(&old_install).expect("创建旧安装目录");
    fs::write(old_install.join("keep.txt"), b"old").expect("写入旧安装文件");

    let mut download =
        StagedDownload::create(&base, ArtifactKind::Portable, 16).expect("创建便携包暂存");
    download.write_all(b"partial").expect("写入部分便携包");
    let stage_dir = stage_directory(&base);
    download.cancel().expect("取消并清理暂存");

    assert!(!stage_dir.exists());
    assert_eq!(fs::read(old_install.join("keep.txt")).unwrap(), b"old");
}

#[test]
fn writes_never_cross_the_limit_and_rejected_bytes_are_not_committed() {
    let test_dir = TestDir::new("limit");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");

    let mut download =
        StagedDownload::create(&base, ArtifactKind::Installer, 4).expect("创建暂存下载");
    assert_eq!(download.write(b"abc").unwrap(), 3);
    let error = download.write(b"de").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    let stage_dir = stage_directory(&base);
    let completed = download.finish(3).expect("被拒绝的写入不进入文件");

    assert_eq!(fs::read(completed.path()).unwrap(), b"abc");
    assert_eq!(stage_dir, completed.path().parent().unwrap());
    drop(completed);
    assert!(!stage_dir.exists());
}

#[test]
fn invalid_limits_are_rejected_before_creating_a_directory() {
    let test_dir = TestDir::new("invalid-limit");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");

    for limit in [0, staging::MAX_ARTIFACT_BYTES + 1] {
        let error = StagedDownload::create(&base, ArtifactKind::Installer, limit)
            .err()
            .expect("无效上限必须失败");
        assert!(matches!(error, StagingError::InvalidLimit));
    }
    assert!(fs::read_dir(&base).unwrap().next().is_none());
}

struct PartialWriter {
    bytes: Vec<u8>,
    budget: usize,
    fail_next: bool,
}

impl Write for PartialWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.fail_next {
            self.fail_next = false;
            return Err(io::Error::other("模拟写入失败"));
        }
        let count = self.budget.min(buffer.len());
        self.bytes.extend_from_slice(&buffer[..count]);
        self.budget -= count;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn in_memory_partial_writes_failures_and_limits_are_counted_exactly() {
    let mut writer = PartialWriter {
        bytes: Vec::new(),
        budget: 3,
        fail_next: false,
    };
    let mut written = 0;

    assert_eq!(
        staging::simulate_write(&mut writer, &mut written, 4, b"abcd").unwrap(),
        3
    );
    assert_eq!(written, 3);
    assert_eq!(writer.bytes, b"abc");

    writer.fail_next = true;
    let error = staging::simulate_write(&mut writer, &mut written, 4, b"d")
        .expect_err("写入失败必须原样返回");
    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert_eq!(written, 3);
    assert_eq!(writer.bytes, b"abc");

    let error = staging::simulate_write(&mut writer, &mut written, 4, b"de")
        .expect_err("超过上限时不得调用写入器");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(written, 3);
    assert_eq!(writer.bytes, b"abc");

    writer.budget = 0;
    let error = staging::simulate_write(&mut writer, &mut written, 4, b"d")
        .expect_err("零进展写入必须失败");
    assert_eq!(error.kind(), io::ErrorKind::WriteZero);
    assert_eq!(written, 3);
}

#[test]
fn finish_rejects_invalid_or_partial_lengths_and_returns_cleanup_result() {
    let test_dir = TestDir::new("length");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");

    let mut short = StagedDownload::create(&base, ArtifactKind::Installer, 16).expect("创建短下载");
    short.write_all(b"abc").expect("写入短下载");
    let stage_dir = stage_directory(&base);
    let error = short.finish(4).expect_err("长度不足必须失败");
    assert!(matches!(
        error.reason,
        StagingError::SizeMismatch {
            expected: 4,
            actual: 3
        }
    ));
    assert!(error.cleanup.is_ok());
    assert!(!stage_dir.exists());

    let mut empty = StagedDownload::create(&base, ArtifactKind::Portable, 16).expect("创建空下载");
    empty.write_all(b"zip").expect("写入空下载");
    let error = empty.finish(0).expect_err("零长度必须失败");
    assert!(matches!(error.reason, StagingError::InvalidExpectedLength));
    assert!(error.cleanup.is_ok());

    let mut too_large =
        StagedDownload::create(&base, ArtifactKind::Installer, 16).expect("创建超限完成测试");
    too_large.write_all(b"abc").expect("写入超限完成测试");
    let error = too_large.finish(17).expect_err("超过创建上限必须失败");
    assert!(matches!(error.reason, StagingError::InvalidExpectedLength));
    assert!(error.cleanup.is_ok());
}

#[test]
fn token_collisions_are_retried_and_exhaustion_is_rejected() {
    let test_dir = TestDir::new("collision");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let colliding = [0u8; 16];
    fs::create_dir(base.join(format!("um2api-update-{}", hex(&colliding))))
        .expect("预置合成碰撞目录");

    let tokens = [colliding, [1u8; 16]];
    let mut token_index = 0;
    let error = StagedDownload::create_with_test_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || {
            let token = tokens[token_index];
            token_index += 1;
            Ok(token)
        },
        |_| {},
    )
    .expect("碰撞后应重试")
    .finish(0)
    .expect_err("空文件不能完成");
    assert!(matches!(error.reason, StagingError::InvalidExpectedLength));
    assert!(
        base.join(format!("um2api-update-{}", hex(&[1u8; 16])))
            .exists()
            == false
    );

    let exhausted = StagedDownload::create_with_test_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(colliding),
        |_| {},
    );
    assert!(matches!(
        exhausted.err(),
        Some(StagingError::CollisionExhausted)
    ));
    assert!(base
        .join(format!("um2api-update-{}", hex(&colliding)))
        .exists());
}

#[test]
fn an_existing_target_is_never_overwritten_or_deleted() {
    let test_dir = TestDir::new("existing-target");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [2u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));

    let error = StagedDownload::create_with_test_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |created| {
            fs::write(created.join("UM2API-Setup-x64.exe"), b"foreign").expect("预置已有目标");
        },
    )
    .err()
    .expect("已存在目标必须失败");
    assert!(matches!(
        error,
        StagingError::CleanupFailed { ref reason, ref cleanup }
            if matches!(reason.as_ref(), StagingError::ExistingTarget)
                && matches!(cleanup, CleanupError::Io(_))
    ));
    assert_eq!(
        fs::read(stage.join("UM2API-Setup-x64.exe")).unwrap(),
        b"foreign"
    );
    assert!(stage.exists());
}

#[test]
fn create_file_failure_removes_the_empty_private_stage_and_keeps_the_original_error() {
    let test_dir = TestDir::new("create-failure-cleanup");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [3u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));

    let error = StagedDownload::create_with_test_operation_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |_| {},
        |_| {
            Err(StagingError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "模拟创建失败",
            )))
        },
        || Ok(()),
    )
    .err()
    .expect("创建文件失败必须返回错误");

    assert!(matches!(
        error,
        StagingError::Io(ref error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    assert!(!stage.exists());
    assert!(fs::read_dir(&base).unwrap().next().is_none());
}

#[cfg(unix)]
#[test]
fn stage_replaced_during_creation_never_receives_a_download_file() {
    for replace_at in 0..3 {
        let test_dir = TestDir::new("stage-directory-replaced");
        let base = test_dir.path.join("base");
        fs::create_dir(&base).unwrap();
        let token = [7u8; 16];
        let stage = base.join(format!("um2api-update-{}", hex(&token)));
        let moved = base.join("original");
        let swap = |step: usize| {
            if step == replace_at {
                fs::rename(&stage, &moved).unwrap();
                fs::create_dir(&stage).unwrap();
                fs::write(stage.join("foreign"), b"keep").unwrap();
            }
        };
        let result = StagedDownload::create_with_test_directory_hooks(
            &base,
            ArtifactKind::Installer,
            16,
            || Ok(token),
            |_| swap(2),
            |_| {
                swap(0);
                Ok(())
            },
            |_| {
                swap(1);
                Ok(())
            },
        );
        assert!(
            result.is_err(),
            "accepted a replacement at step {replace_at}"
        );
        assert!(moved.is_dir());
        assert_eq!(fs::read(stage.join("foreign")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&stage).unwrap().count(), 1);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_create_file_hook_swap_is_anchored_and_preserves_replacement() {
    let test_dir = TestDir::new("linux-create-race");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [12u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));
    let moved = base.join("original");
    let created = stage.join("UM2API-Setup-x64.exe");
    let moved_created = moved.join("UM2API-Setup-x64.exe");
    let mut swapped = false;

    let error = StagedDownload::create_with_test_operation_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |_| {},
        |path| {
            fs::rename(&stage, &moved).expect("移动已校验的暂存目录");
            fs::create_dir(&stage).expect("创建同名替换目录");
            fs::write(stage.join("foreign.bin"), b"keep").expect("写入替身内的旁人文件");
            swapped = true;
            staging::create_platform_file(path)
        },
        || Ok(()),
    )
    .err()
    .expect("替换目录后创建文件必须被拒绝");

    assert!(swapped, "替换钩子必须执行");
    assert!(
        matches!(
            error,
            StagingError::CleanupFailed { ref reason, ref cleanup }
                if matches!(reason.as_ref(), StagingError::IdentityChanged)
                    && matches!(cleanup, CleanupError::IdentityChanged)
        ),
        "unexpected error: {error}"
    );
    assert!(!created.exists(), "替身目录不得收到暂存文件");
    assert_eq!(fs::read(stage.join("foreign.bin")).unwrap(), b"keep");
    assert_eq!(fs::read_dir(&stage).unwrap().count(), 1);
    assert!(moved.is_dir(), "原暂存目录必须保留现场");
    assert!(moved_created.is_file(), "创建必须锚定到已持有的原目录");
}

#[cfg(not(windows))]
#[test]
fn directory_open_failure_reports_unconfirmed_cleanup_and_preserves_replacement() {
    let test_dir = TestDir::new("directory-open-cleanup");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [9u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));
    let moved = base.join("um2api-update-moved");
    let mut replaced = false;

    let error = StagedDownload::create_with_test_directory_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |_| {},
        |directory| {
            assert_eq!(directory, stage);
            fs::rename(directory, &moved).expect("移动刚创建的暂存目录");
            fs::write(directory, b"foreign replacement").expect("用普通文件替换暂存目录");
            replaced = true;
            Ok(())
        },
        |_| Ok(()),
    )
    .err()
    .expect("目录打开失败必须返回错误");

    assert!(replaced, "替换钩子必须执行");
    match error {
        StagingError::CleanupFailed { reason, cleanup } => {
            assert!(matches!(
                *reason,
                StagingError::Io(_) | StagingError::UnsafeDirectory
            ));
            match cleanup {
                CleanupError::IdentityChanged => {}
                CleanupError::Io(ref error)
                    if error.to_string().contains("无法确认新建暂存目录身份") => {}
                other => panic!("清理失败信号不明确：{other}"),
            }
        }
        other => panic!("应区分原错误与未确认清理，实际为：{other}"),
    }
    assert_eq!(fs::read(&stage).unwrap(), b"foreign replacement");
    assert!(moved.is_dir(), "无法证明身份的目录不得删除");
    fs::remove_file(&stage).unwrap();
    fs::remove_dir(&moved).unwrap();
}

#[test]
fn post_open_failure_removes_verified_stage_and_keeps_original_error() {
    let test_dir = TestDir::new("post-open-cleanup");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [10u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));
    let mut opened = false;

    let error = StagedDownload::create_with_test_directory_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |_| {},
        |_| Ok(()),
        |directory| {
            assert_eq!(directory, stage);
            assert!(directory.is_dir());
            opened = true;
            Err(StagingError::Io(io::Error::other("模拟目录打开后失败")))
        },
    )
    .err()
    .expect("目录打开后失败必须返回错误");

    assert!(opened, "打开后失败钩子必须执行");
    assert!(
        matches!(
            error,
            StagingError::Io(ref error)
                if error.kind() == io::ErrorKind::Other
                    && error.to_string().contains("模拟目录打开后失败")
        ),
        "unexpected error: {error}"
    );
    assert!(!stage.exists(), "已确认身份的空暂存目录必须清理");
    assert!(fs::read_dir(&base).unwrap().next().is_none());
}

#[cfg(windows)]
#[test]
fn created_directory_handle_blocks_empty_stage_replacement_before_post_open_failure() {
    let test_dir = TestDir::new("atomic-directory-replacement");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [11u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));
    let moved = base.join("um2api-update-moved");
    let sentinel = base.join("keep.txt");
    fs::write(&sentinel, b"keep").expect("写入合成哨兵文件");
    let mut rename_rejected = false;
    let mut replaced = false;

    let error = StagedDownload::create_with_test_directory_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |_| {},
        |directory| {
            assert!(
                fs::remove_dir(directory).is_err(),
                "原子创建句柄必须阻止删除新建暂存目录"
            );
            rename_rejected = fs::rename(directory, &moved).is_err();
            if !rename_rejected {
                fs::create_dir(directory).expect("创建同名替换目录");
                replaced = true;
            }
            Ok(())
        },
        |_| Err(StagingError::Io(io::Error::other("模拟打开后失败"))),
    )
    .err()
    .expect("打开后失败必须返回错误");

    assert!(rename_rejected, "原子创建句柄必须阻止移动新建暂存目录");
    assert!(!replaced, "不应创建替换目录");
    assert!(matches!(
        error,
        StagingError::Io(ref error) if error.to_string().contains("模拟打开后失败")
    ));
    assert!(!stage.exists(), "原暂存目录必须按已核实句柄清理");
    assert!(!moved.exists(), "不得留下其他目录");
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
    assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
}

#[test]
fn prepare_file_failure_removes_the_created_file_and_empty_private_stage() {
    let test_dir = TestDir::new("prepare-failure-cleanup");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [4u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));

    let error = StagedDownload::create_with_test_operation_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |_| {},
        staging::create_platform_file,
        || Err(StagingError::Io(io::Error::other("模拟准备失败"))),
    )
    .err()
    .expect("准备文件失败必须返回错误");

    assert!(matches!(
        error,
        StagingError::Io(ref error) if error.kind() == io::ErrorKind::Other
    ));
    assert!(!stage.exists());
    assert!(fs::read_dir(&base).unwrap().next().is_none());
}

#[test]
fn create_file_failure_reports_unfinished_cleanup_without_deleting_foreign_content() {
    let test_dir = TestDir::new("create-cleanup-failure");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [5u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));

    let error = StagedDownload::create_with_test_operation_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |directory| {
            fs::write(directory.join("foreign.bin"), b"foreign").expect("写入外部文件");
        },
        |_| {
            Err(StagingError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "模拟创建失败",
            )))
        },
        || Ok(()),
    )
    .err()
    .expect("创建文件失败必须返回错误");

    let message = error.to_string();
    assert!(message.contains("模拟创建失败"));
    assert!(message.contains("清理也失败"));
    match error {
        StagingError::CleanupFailed { reason, cleanup } => {
            assert!(matches!(
                *reason,
                StagingError::Io(ref error) if error.kind() == io::ErrorKind::PermissionDenied
            ));
            assert!(matches!(cleanup, CleanupError::Io(_)));
        }
        other => panic!("应同时保留原错误和清理失败，实际为：{other}"),
    }
    assert_eq!(fs::read(stage.join("foreign.bin")).unwrap(), b"foreign");
    assert!(stage.exists());
}

#[test]
fn prepare_file_failure_keeps_foreign_content_and_removes_only_the_created_file() {
    let test_dir = TestDir::new("prepare-cleanup-boundary");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [6u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));
    let created = stage.join("UM2API-Setup-x64.exe");
    let foreign = stage.join("foreign.bin");

    let error = StagedDownload::create_with_test_operation_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |directory| {
            fs::write(directory.join("foreign.bin"), b"foreign").expect("写入外部文件");
        },
        staging::create_platform_file,
        || Err(StagingError::Io(io::Error::other("模拟准备失败"))),
    )
    .err()
    .expect("准备文件失败必须返回错误");

    match error {
        StagingError::CleanupFailed { reason, cleanup } => {
            assert!(matches!(
                *reason,
                StagingError::Io(ref error) if error.kind() == io::ErrorKind::Other
            ));
            assert!(matches!(cleanup, CleanupError::Io(_)));
        }
        other => panic!("应同时保留原错误和清理失败，实际为：{other}"),
    }
    assert!(!created.exists());
    assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
    assert!(stage.exists());
}

#[test]
fn prepare_file_failure_never_removes_a_hard_linked_file_or_its_stage() {
    let test_dir = TestDir::new("prepare-hard-link");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [7u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));
    let created = stage.join("UM2API-Setup-x64.exe");
    let linked = base.join("linked-copy.exe");

    let error = StagedDownload::create_with_test_operation_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |_| {},
        |path| {
            let file = staging::create_platform_file(path)?;
            fs::hard_link(path, &linked).expect("创建合成硬链接");
            Ok(file)
        },
        || Ok(()),
    )
    .err()
    .expect("硬链接必须被拒绝");

    match error {
        StagingError::CleanupFailed { reason, cleanup } => {
            assert!(matches!(*reason, StagingError::HardLink));
            assert!(matches!(cleanup, CleanupError::HardLink));
        }
        other => panic!("应同时保留硬链接错误和清理失败，实际为：{other}"),
    }
    assert!(created.exists());
    assert!(linked.exists());
    assert!(stage.exists());
}

#[cfg(unix)]
#[test]
fn prepare_file_failure_never_follows_or_removes_a_replacement_symlink() {
    use std::os::unix::fs::symlink;

    let test_dir = TestDir::new("prepare-symlink");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let token = [8u8; 16];
    let stage = base.join(format!("um2api-update-{}", hex(&token)));
    let created = stage.join("UM2API-Setup-x64.exe");
    let foreign = base.join("foreign.bin");
    fs::write(&foreign, b"foreign").expect("写入外部文件");

    let error = StagedDownload::create_with_test_operation_hooks(
        &base,
        ArtifactKind::Installer,
        16,
        || Ok(token),
        |_| {},
        staging::create_platform_file,
        || {
            fs::remove_file(&created).expect("移除本轮创建的普通文件");
            symlink(&foreign, &created).expect("创建替换符号链接");
            Err(StagingError::Io(io::Error::other("模拟准备失败")))
        },
    )
    .err()
    .expect("准备文件失败必须返回错误");

    match error {
        StagingError::CleanupFailed { reason, cleanup } => {
            assert!(matches!(
                *reason,
                StagingError::Io(ref error) if error.kind() == io::ErrorKind::Other
            ));
            assert!(matches!(cleanup, CleanupError::IdentityChanged));
        }
        other => panic!("应同时保留原错误和清理失败，实际为：{other}"),
    }
    assert!(fs::symlink_metadata(&created)
        .expect("替换符号链接必须保留")
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
    assert!(stage.exists());
}

#[test]
fn concurrent_downloads_receive_distinct_private_stage_directories() {
    let test_dir = TestDir::new("concurrent");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let barrier = Arc::new(Barrier::new(8));
    let mut workers = Vec::new();
    for index in 0..8 {
        let base = base.clone();
        let barrier = Arc::clone(&barrier);
        workers.push(thread::spawn(move || {
            barrier.wait();
            let mut download = StagedDownload::create(&base, ArtifactKind::Installer, 64)
                .expect("并发创建暂存下载");
            let payload = format!("payload-{index}");
            download
                .write_all(payload.as_bytes())
                .expect("写入并发载荷");
            download.finish(payload.len() as u64).expect("完成并发下载")
        }));
    }
    let completed: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().expect("等待并发下载"))
        .collect();
    let mut paths: Vec<_> = completed
        .iter()
        .map(|item| item.path().to_path_buf())
        .collect();
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 8);
    assert!(completed
        .iter()
        .all(|item| item.path().parent().unwrap().parent().unwrap() == base));
    drop(completed);
    assert!(fs::read_dir(&base).unwrap().next().is_none());
}

#[test]
fn external_writers_and_rename_are_blocked_while_staged_file_is_held() {
    let test_dir = TestDir::new("held");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let mut download =
        StagedDownload::create(&base, ArtifactKind::Installer, 16).expect("创建暂存下载");
    download.write_all(b"abc").expect("写入暂存文件");
    let stage_dir = stage_directory(&base);
    let staged_file = stage_dir.join("UM2API-Setup-x64.exe");

    assert_eq!(fs::read(&staged_file).unwrap(), b"abc");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::metadata(&staged_file).unwrap().permissions();
        assert_eq!(permissions.mode() & 0o777, 0o400);
    }
    let writer = fs::OpenOptions::new().write(true).open(&staged_file);
    assert!(writer.is_err(), "其他写句柄不得打开暂存文件");
    let moved_stage = base.join("moved-stage");
    let renamed = fs::rename(&stage_dir, &moved_stage);
    #[cfg(windows)]
    {
        assert!(renamed.is_err(), "暂存目录在完成前不得被替换");
        let completed = download.finish(3).expect("原文件仍可完成");
        assert_eq!(fs::read(completed.path()).unwrap(), b"abc");
        drop(completed);
        assert!(!stage_dir.exists());
    }
    #[cfg(unix)]
    {
        renamed.expect("Unix 上允许重命名以模拟目录替换");
        let error = download.finish(3).expect_err("目录替换必须被拒绝");
        assert!(matches!(error.reason, StagingError::IdentityChanged));
        assert!(error.cleanup.is_err());
        assert!(moved_stage.exists());
    }
}

#[test]
fn parent_directory_replacement_is_blocked_or_rejected_by_identity() {
    let test_dir = TestDir::new("parent-replacement");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let mut download =
        StagedDownload::create(&base, ArtifactKind::Installer, 16).expect("创建暂存下载");
    download.write_all(b"abc").expect("写入暂存文件");
    let moved_base = test_dir.path.join("moved-base");
    let renamed = fs::rename(&base, &moved_base);

    #[cfg(windows)]
    {
        assert!(renamed.is_err(), "父目录在完成前不得被替换");
        let completed = download.finish(3).expect("原父目录仍可完成");
        assert_eq!(fs::read(completed.path()).unwrap(), b"abc");
        drop(completed);
        assert!(base.exists());
        assert!(!moved_base.exists());
        assert!(fs::read_dir(&base).unwrap().next().is_none());
    }
    #[cfg(unix)]
    {
        renamed.expect("Unix 上允许重命名以模拟父目录替换");
        let error = download.finish(3).expect_err("父目录替换必须被拒绝");
        assert!(matches!(error.reason, StagingError::IdentityChanged));
        assert!(error.cleanup.is_err());
        assert!(moved_base.exists());
    }
}

#[test]
fn hard_links_are_rejected_and_never_removed_during_cleanup() {
    let test_dir = TestDir::new("hard-link");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let mut download =
        StagedDownload::create(&base, ArtifactKind::Installer, 16).expect("创建暂存下载");
    download.write_all(b"abc").expect("写入暂存文件");
    let stage_dir = stage_directory(&base);
    let staged_file = stage_dir.join("UM2API-Setup-x64.exe");
    let linked_file = base.join("linked-copy.exe");
    fs::hard_link(&staged_file, &linked_file).expect("创建合成硬链接");

    let error = download.finish(3).expect_err("硬链接必须被拒绝");
    assert!(matches!(error.reason, StagingError::HardLink));
    assert!(matches!(error.cleanup, Err(CleanupError::HardLink)));
    assert!(staged_file.exists());
    assert!(linked_file.exists());
    fs::remove_file(&staged_file).unwrap();
    fs::remove_file(&linked_file).unwrap();
    fs::remove_dir(&stage_dir).unwrap();
}

#[test]
fn cancel_removes_only_the_created_file_and_reports_unexpected_content() {
    let test_dir = TestDir::new("cleanup-boundary");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let mut download =
        StagedDownload::create(&base, ArtifactKind::Portable, 16).expect("创建暂存下载");
    download.write_all(b"zip").expect("写入暂存文件");
    let stage_dir = stage_directory(&base);
    let foreign = stage_dir.join("foreign.bin");
    fs::write(&foreign, b"foreign").expect("写入外部文件");

    let cleanup = download.cancel();
    assert!(cleanup.is_err());
    assert!(!stage_dir.join("UM2API-Windows-x64.zip").exists());
    assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
    assert!(stage_dir.exists());
}

#[test]
fn completed_cleanup_returns_an_explicit_result_for_unknown_content() {
    let test_dir = TestDir::new("completed-cleanup");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let mut download =
        StagedDownload::create(&base, ArtifactKind::Installer, 16).expect("创建暂存下载");
    download.write_all(b"abc").expect("写入暂存文件");
    let completed = download.finish(3).expect("完成暂存下载");
    let stage_dir = completed.path().parent().unwrap().to_path_buf();
    let foreign = stage_dir.join("foreign.bin");
    fs::write(&foreign, b"foreign").expect("写入外部文件");

    let cleanup = completed.cleanup();
    assert!(cleanup.is_err());
    assert!(!stage_dir.join("UM2API-Setup-x64.exe").exists());
    assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
    assert!(stage_dir.exists());
}

#[test]
fn finish_reports_cleanup_failure_after_a_length_error() {
    let test_dir = TestDir::new("finish-cleanup");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let mut download =
        StagedDownload::create(&base, ArtifactKind::Installer, 16).expect("创建暂存下载");
    download.write_all(b"abc").expect("写入暂存文件");
    let stage_dir = stage_directory(&base);
    let foreign = stage_dir.join("foreign.bin");
    fs::write(&foreign, b"foreign").expect("写入外部文件");

    let error = download.finish(4).expect_err("短文件必须失败");
    assert!(matches!(
        error.reason,
        StagingError::SizeMismatch {
            expected: 4,
            actual: 3
        }
    ));
    assert!(error.cleanup.is_err());
    assert!(foreign.exists());
    assert!(stage_dir.exists());
}

#[test]
fn relative_non_normal_missing_and_file_parents_are_rejected_without_path_leaks() {
    let test_dir = TestDir::new("unsafe-parent");
    let base = test_dir.path.join("PRIVATE_BASE");
    fs::create_dir(&base).expect("创建合成基础目录");
    let file_parent = base.join("PRIVATE_FILE");
    fs::write(&file_parent, b"x").expect("创建普通文件");

    let candidates = [
        PathBuf::from("PRIVATE_RELATIVE"),
        base.join("PRIVATE_PARENT").join(".."),
        base.join("PRIVATE_MISSING"),
        file_parent,
    ];
    for candidate in candidates {
        let error = StagedDownload::create(&candidate, ArtifactKind::Installer, 16)
            .err()
            .expect("不可信父路径必须失败");
        let message = error.to_string();
        assert!(!message.contains("PRIVATE_"));
        assert!(!message.contains(test_dir.path.to_string_lossy().as_ref()));
    }
}

#[cfg(windows)]
#[test]
fn non_normal_windows_parent_components_are_rejected_before_opening() {
    let test_dir = TestDir::new("windows-non-normal");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");

    for name in ["PRIVATE.", "PRIVATE ", "PRIVATE::$DATA", "NUL"] {
        let error = StagedDownload::create(&base.join(name), ArtifactKind::Installer, 16)
            .err()
            .expect("非正常 Windows 父组件必须被拒绝");
        assert!(matches!(error, StagingError::InvalidParent));
        let message = error.to_string();
        assert!(!message.contains("PRIVATE"));
        assert!(!message.contains(test_dir.path.to_string_lossy().as_ref()));
    }
}

#[cfg(windows)]
#[test]
fn junctions_in_the_parent_chain_are_rejected() {
    let test_dir = TestDir::new("junction");
    let target = test_dir.path.join("target");
    fs::create_dir(&target).expect("创建合成目标目录");
    let nested = target.join("nested");
    fs::create_dir(&nested).expect("创建嵌套合成目标目录");
    let junction = test_dir.path.join("junction");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("创建合成 junction");
    assert!(status.success(), "测试环境应允许创建目录 junction");

    let error = StagedDownload::create(&junction.join("nested"), ArtifactKind::Installer, 16)
        .err()
        .expect("junction 父目录必须被拒绝");
    assert!(matches!(error, StagingError::UnsafeParent));
    assert_eq!(fs::read_dir(&nested).unwrap().count(), 0);
    fs::remove_dir(&junction).expect("移除合成 junction");
}

#[cfg(unix)]
#[test]
fn symlinked_parents_are_rejected() {
    use std::os::unix::fs::symlink;

    let test_dir = TestDir::new("symlink");
    let target = test_dir.path.join("target");
    fs::create_dir(&target).expect("创建合成目标目录");
    let link = test_dir.path.join("link");
    symlink(&target, &link).expect("创建合成符号链接");

    let error = StagedDownload::create(&link, ArtifactKind::Installer, 16)
        .err()
        .expect("符号链接父目录必须被拒绝");
    assert!(matches!(error, StagingError::UnsafeParent));
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn replaced_file_is_rejected_and_cleanup_preserves_the_replacement() {
    let test_dir = TestDir::new("replace-file");
    let base = test_dir.path.join("base");
    fs::create_dir(&base).expect("创建合成基础目录");
    let mut download =
        StagedDownload::create(&base, ArtifactKind::Installer, 16).expect("创建暂存下载");
    download.write_all(b"abc").expect("写入暂存文件");
    let stage_dir = stage_directory(&base);
    let staged_file = stage_dir.join("UM2API-Setup-x64.exe");
    fs::remove_file(&staged_file).expect("移除原暂存文件");
    fs::write(&staged_file, b"replacement").expect("写入替换文件");

    let error = download.finish(3).expect_err("替换文件必须被拒绝");
    assert!(matches!(error.reason, StagingError::IdentityChanged));
    assert!(error.cleanup.is_err());
    assert_eq!(fs::read(&staged_file).unwrap(), b"replacement");
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::new();
    for &byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}
