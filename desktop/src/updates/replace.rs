//! 便携版更新文件替换内核。

use std::collections::HashSet;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const PAYLOAD_FILES: [&str; 4] = [
    "UM2API.exe",
    "um-gateway.exe",
    "ThirdParty.zip",
    "Readme.txt",
];
const PORTABLE_FLAG: &str = "portable.flag";
const BACKUP_PREFIX: &str = ".um2api-update-backup-";

static NEXT_BACKUP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeginError {
    /// 输入、便携标记、目录或备份冲突未通过检查。
    Invalid(String),
    /// 调用者取消；内层结果说明是否已完成恢复与清理。
    Cancelled { rollback: RollbackOutcome },
    /// 移动或校验失败；内层结果说明是否已完成恢复与清理。
    InstallFailed {
        reason: String,
        rollback: RollbackOutcome,
    },
}

impl std::fmt::Display for BeginError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(reason) => formatter.write_str(reason),
            Self::Cancelled { rollback } => write!(formatter, "更新已取消，{}", rollback.text()),
            Self::InstallFailed { reason, rollback } => {
                write!(formatter, "替换失败：{reason}，{}", rollback.text())
            }
        }
    }
}

impl std::error::Error for BeginError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// 新文件已确认并清理完旧备份。
    Success,
    /// 新文件已确认，但旧备份未完整清理且已保留。
    CleanupFailed(String),
    /// 安装结果已变化，未提交，也未删除备份。
    StateChanged(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollbackOutcome {
    /// 原文件已恢复，旧备份已清理。
    Success,
    /// 原文件已恢复，但备份目录因未知内容或清理错误而保留。
    CleanupFailed(String),
    /// 原文件未完整恢复，旧备份保留。
    RestoreFailed(String),
    /// 当前阶段不允许本次转换；已回滚事务仍可重试备份清理。
    NotPending(String),
}

impl RollbackOutcome {
    fn text(&self) -> String {
        match self {
            Self::Success => "已恢复原文件".into(),
            Self::CleanupFailed(reason) => format!("已恢复原文件，但清理失败：{reason}"),
            Self::RestoreFailed(reason) => format!("恢复原文件失败：{reason}"),
            Self::NotPending(reason) => reason.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    volume: u64,
    index: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileProof {
    identity: FileIdentity,
    len: u64,
    digest: u64,
}

#[derive(Debug)]
struct Entry {
    name: &'static str,
    old: FileProof,
    new: FileProof,
    old_in_backup: bool,
    new_in_root: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Pending,
    Committed,
    RolledBack,
}

#[derive(Debug)]
#[must_use = "替换事务在 Drop 时会尝试回滚"]
pub struct Replacement {
    portable_root: PathBuf,
    staged_root: PathBuf,
    portable_root_id: FileIdentity,
    staged_root_id: FileIdentity,
    flag: FileProof,
    backup_dir: Option<PathBuf>,
    backup_dir_id: Option<FileIdentity>,
    entries: Vec<Entry>,
    phase: Phase,
}

/// 校验两端目录并执行同盘、不覆盖替换；成功后等待 `commit` 或 `rollback`。
pub fn begin<F>(
    portable_root: &Path,
    staged_root: &Path,
    cancelled: F,
) -> Result<Replacement, BeginError>
where
    F: FnMut() -> bool,
{
    let backup_name = format!(
        "{BACKUP_PREFIX}{}-{}",
        std::process::id(),
        NEXT_BACKUP.fetch_add(1, Ordering::Relaxed)
    );
    begin_named(portable_root, staged_root, &backup_name, cancelled)
}

#[cfg(test)]
pub(crate) fn begin_with_backup_name<F>(
    portable_root: &Path,
    staged_root: &Path,
    backup_name: &str,
    cancelled: F,
) -> Result<Replacement, BeginError>
where
    F: FnMut() -> bool,
{
    begin_named(portable_root, staged_root, backup_name, cancelled)
}

fn begin_named<F>(
    portable_root: &Path,
    staged_root: &Path,
    backup_name: &str,
    mut cancelled: F,
) -> Result<Replacement, BeginError>
where
    F: FnMut() -> bool,
{
    if cancelled() {
        return Err(BeginError::Cancelled {
            rollback: RollbackOutcome::Success,
        });
    }

    let portable_root_id = validate_root(portable_root)?;
    let staged_root_id = validate_root(staged_root)?;
    if portable_root_id == staged_root_id
        || is_ancestor(portable_root_id, staged_root)
        || is_ancestor(staged_root_id, portable_root)
    {
        return Err(invalid("原目录与新目录必须相互独立"));
    }
    if portable_root_id.volume != staged_root_id.volume {
        return Err(invalid("原目录与新目录必须在同一文件系统"));
    }

    let flag = validate_flag(portable_root)?;
    let old = validate_old_files(portable_root, portable_root_id)?;
    let new = validate_new_package(staged_root, staged_root_id)?;
    validate_backup_name(backup_name)?;
    let backup_path = portable_root.join(backup_name);
    match fs::symlink_metadata(&backup_path) {
        Ok(_) => return Err(invalid("备份目录已存在")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(BeginError::InstallFailed {
                reason: io_reason("检查备份目录", error),
                rollback: RollbackOutcome::Success,
            });
        }
    }
    if cancelled() {
        return Err(BeginError::Cancelled {
            rollback: RollbackOutcome::Success,
        });
    }
    if let Err(error) = fs::create_dir(&backup_path) {
        let reason = io_reason("创建备份目录", error);
        return Err(BeginError::InstallFailed {
            reason,
            rollback: RollbackOutcome::Success,
        });
    }
    let backup_dir_id = match directory_identity(&backup_path) {
        Ok(identity) => identity,
        Err(reason) => {
            let rollback = match fs::remove_dir(&backup_path) {
                Ok(()) => RollbackOutcome::Success,
                Err(error) => RollbackOutcome::CleanupFailed(io_reason("清理空备份目录", error)),
            };
            return Err(BeginError::InstallFailed { reason, rollback });
        }
    };

    let entries = PAYLOAD_FILES
        .iter()
        .zip(old)
        .zip(new)
        .map(|((name, old), new)| Entry {
            name,
            old,
            new,
            old_in_backup: false,
            new_in_root: false,
        })
        .collect();
    let mut transaction = Replacement {
        portable_root: portable_root.to_owned(),
        staged_root: staged_root.to_owned(),
        portable_root_id,
        staged_root_id,
        flag,
        backup_dir: Some(backup_path),
        backup_dir_id: Some(backup_dir_id),
        entries,
        phase: Phase::Pending,
    };
    match transaction.install(&mut cancelled) {
        Ok(()) => Ok(transaction),
        Err(InstallError::Cancelled) => {
            let rollback = transaction.rollback();
            Err(BeginError::Cancelled { rollback })
        }
        Err(InstallError::Failed(reason)) => {
            let rollback = transaction.rollback();
            Err(BeginError::InstallFailed { reason, rollback })
        }
    }
}

enum InstallError {
    Cancelled,
    Failed(String),
}

impl Replacement {
    /// 确认新文件仍归属本次替换后清理旧备份；清理失败会保留备份。
    pub fn commit(&mut self) -> CommitOutcome {
        match self.phase {
            Phase::RolledBack => {
                return CommitOutcome::StateChanged("事务已回滚，不能提交".into());
            }
            Phase::Pending => {
                if let Err(reason) = self.verify_installed() {
                    return CommitOutcome::StateChanged(reason);
                }
                self.phase = Phase::Committed;
            }
            Phase::Committed => {}
        }
        match self.cleanup_backup() {
            Ok(()) => CommitOutcome::Success,
            Err(reason) => CommitOutcome::CleanupFailed(reason),
        }
    }

    /// 按相反顺序恢复原文件；未知归属路径不覆盖，未完成的备份不删除。
    pub fn rollback(&mut self) -> RollbackOutcome {
        match self.phase {
            Phase::Committed => {
                return RollbackOutcome::NotPending("事务已提交，不能再回滚".into());
            }
            Phase::RolledBack => return self.cleanup_after_restore(),
            Phase::Pending => {}
        }

        let mut failure = None;
        for index in (0..self.entries.len()).rev() {
            if let Err(reason) = self.verify_roots() {
                failure.get_or_insert(reason);
                continue;
            }
            if self.entries[index].old_in_backup {
                if let Err(reason) = self.verify_backup_dir() {
                    failure.get_or_insert(reason);
                    continue;
                }
            }
            let entry = &mut self.entries[index];
            let root_path = self.portable_root.join(entry.name);
            let staged_path = self.staged_root.join(entry.name);
            if entry.new_in_root {
                match fs::symlink_metadata(&root_path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        entry.new_in_root = false;
                    }
                    Err(error) => {
                        failure.get_or_insert(io_reason("检查新文件", error));
                        continue;
                    }
                    Ok(_) => match file_proof(&root_path) {
                        Ok(proof) if proof == entry.new => {
                            if let Err(error) = move_no_replace(&root_path, &staged_path) {
                                failure.get_or_insert(io_reason("移回新文件", error));
                                continue;
                            }
                            entry.new_in_root = false;
                        }
                        Ok(_) => {
                            failure.get_or_insert("原路径出现归属不明的文件，未覆盖".into());
                            continue;
                        }
                        Err(reason) => {
                            failure.get_or_insert(reason);
                            continue;
                        }
                    },
                }
            }
            if entry.old_in_backup {
                let Some(backup_dir) = self.backup_dir.as_ref() else {
                    failure.get_or_insert("备份目录记录缺失，未覆盖".into());
                    continue;
                };
                let backup_path = backup_dir.join(entry.name);
                match file_proof(&backup_path) {
                    Ok(proof) if proof == entry.old => {}
                    Ok(_) => {
                        failure.get_or_insert("旧备份校验不一致，未删除备份".into());
                        continue;
                    }
                    Err(reason) => {
                        failure.get_or_insert(reason);
                        continue;
                    }
                }
                if let Err(error) = move_no_replace(&backup_path, &root_path) {
                    failure.get_or_insert(io_reason("恢复原文件", error));
                    continue;
                }
                entry.old_in_backup = false;
            }
        }

        if let Some(reason) = failure {
            return RollbackOutcome::RestoreFailed(reason);
        }
        self.phase = Phase::RolledBack;
        self.cleanup_after_restore()
    }

    fn install(&mut self, cancelled: &mut impl FnMut() -> bool) -> Result<(), InstallError> {
        for index in 0..self.entries.len() {
            if cancelled() {
                return Err(InstallError::Cancelled);
            }
            self.verify_roots().map_err(InstallError::Failed)?;
            self.verify_flag().map_err(InstallError::Failed)?;
            self.verify_backup_dir().map_err(InstallError::Failed)?;

            let name = self.entries[index].name;
            let root_path = self.portable_root.join(name);
            let staged_path = self.staged_root.join(name);
            let backup_path = self
                .backup_dir
                .as_ref()
                .expect("备份目录在事务期间存在")
                .join(name);

            match file_proof(&root_path) {
                Ok(proof) if proof == self.entries[index].old => {}
                Ok(_) => return Err(InstallError::Failed("原文件身份发生变化".into())),
                Err(reason) => return Err(InstallError::Failed(reason)),
            }
            match fs::symlink_metadata(&backup_path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Ok(_) => return Err(InstallError::Failed("备份路径已存在".into())),
                Err(error) => {
                    return Err(InstallError::Failed(io_reason("检查备份路径", error)));
                }
            }
            move_no_replace(&root_path, &backup_path)
                .map_err(|error| InstallError::Failed(io_reason("暂存原文件", error)))?;
            self.entries[index].old_in_backup = true;
            self.verify_backup_dir().map_err(InstallError::Failed)?;
            verify_proof(&backup_path, self.entries[index].old).map_err(InstallError::Failed)?;

            if cancelled() {
                return Err(InstallError::Cancelled);
            }
            self.verify_backup_dir().map_err(InstallError::Failed)?;
            verify_proof(&backup_path, self.entries[index].old).map_err(InstallError::Failed)?;
            verify_proof(&staged_path, self.entries[index].new).map_err(InstallError::Failed)?;
            move_no_replace(&staged_path, &root_path)
                .map_err(|error| InstallError::Failed(io_reason("写入新文件", error)))?;
            self.entries[index].new_in_root = true;
            verify_proof(&root_path, self.entries[index].new).map_err(InstallError::Failed)?;
            if cancelled() {
                return Err(InstallError::Cancelled);
            }
        }
        self.verify_installed().map_err(InstallError::Failed)
    }

    fn verify_roots(&self) -> Result<(), String> {
        if checked_root_identity(&self.portable_root)? != self.portable_root_id {
            return Err("原目录身份发生变化".into());
        }
        if checked_root_identity(&self.staged_root)? != self.staged_root_id {
            return Err("新目录身份发生变化".into());
        }
        Ok(())
    }

    fn verify_backup_dir(&self) -> Result<(), String> {
        let backup_dir = self.backup_dir.as_ref().ok_or("备份目录记录缺失")?;
        let expected = self.backup_dir_id.ok_or("备份目录身份记录缺失")?;
        if directory_identity(backup_dir)? != expected {
            return Err("备份目录身份发生变化".into());
        }
        Ok(())
    }

    fn verify_flag(&self) -> Result<(), String> {
        verify_proof(&self.portable_root.join(PORTABLE_FLAG), self.flag)
    }

    fn verify_installed(&self) -> Result<(), String> {
        self.verify_roots()?;
        self.verify_flag()?;
        self.verify_backup_dir()?;
        for entry in &self.entries {
            verify_proof(&self.portable_root.join(entry.name), entry.new)?;
            if !entry.old_in_backup {
                return Err("旧文件备份不完整".into());
            }
            let backup_path = self
                .backup_dir
                .as_ref()
                .ok_or("备份目录记录缺失")?
                .join(entry.name);
            verify_proof(&backup_path, entry.old)?;
        }
        Ok(())
    }

    fn cleanup_after_restore(&mut self) -> RollbackOutcome {
        match self.cleanup_backup() {
            Ok(()) => RollbackOutcome::Success,
            Err(reason) => RollbackOutcome::CleanupFailed(reason),
        }
    }

    fn cleanup_backup(&mut self) -> Result<(), String> {
        let Some(backup_dir) = self.backup_dir.clone() else {
            return Ok(());
        };
        let expected: Vec<(&'static str, FileProof)> = self
            .entries
            .iter()
            .filter(|entry| entry.old_in_backup)
            .map(|entry| (entry.name, entry.old))
            .collect();
        let metadata = match fs::symlink_metadata(&backup_dir) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound && expected.is_empty() => {
                self.backup_dir = None;
                self.backup_dir_id = None;
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err("旧备份目录缺失，未删除其他文件".into());
            }
            Err(error) => return Err(io_reason("检查备份目录", error)),
        };
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err("备份路径不再是普通目录，已保留".into());
        }
        let identity = directory_identity(&backup_dir)?;
        if Some(identity) != self.backup_dir_id {
            return Err("备份目录身份发生变化，已保留".into());
        }

        let mut actual = HashSet::new();
        let entries =
            fs::read_dir(&backup_dir).map_err(|error| io_reason("读取备份目录", error))?;
        for entry in entries {
            let entry = entry.map_err(|error| io_reason("读取备份目录", error))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "备份目录出现未知内容，已保留".to_string())?;
            if !expected
                .iter()
                .any(|(expected_name, _)| *expected_name == name)
                || !actual.insert(name)
            {
                return Err("备份目录出现未知内容，已保留".into());
            }
        }
        if actual.len() != expected.len()
            || expected.iter().any(|(name, _)| !actual.contains(*name))
        {
            return Err("旧备份不完整，已保留".into());
        }
        for (name, proof) in &expected {
            verify_proof(&backup_dir.join(name), *proof)?;
        }
        for index in 0..self.entries.len() {
            if !self.entries[index].old_in_backup {
                continue;
            }
            let name = self.entries[index].name;
            fs::remove_file(backup_dir.join(name))
                .map_err(|error| io_reason("清理旧文件", error))?;
            self.entries[index].old_in_backup = false;
        }
        fs::remove_dir(&backup_dir).map_err(|error| io_reason("清理备份目录", error))?;
        self.backup_dir = None;
        self.backup_dir_id = None;
        Ok(())
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        if self.phase != Phase::Committed {
            let _ = self.rollback();
        }
    }
}

fn invalid(reason: impl Into<String>) -> BeginError {
    BeginError::Invalid(reason.into())
}

fn validate_root(root: &Path) -> Result<FileIdentity, BeginError> {
    checked_root_identity(root).map_err(invalid)
}

fn checked_root_identity(root: &Path) -> Result<FileIdentity, String> {
    validate_local_absolute(root).map_err(|error| error.to_string())?;
    let ancestors: Vec<&Path> = root.ancestors().collect();
    for ancestor in ancestors.into_iter().rev() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let metadata =
            fs::symlink_metadata(ancestor).map_err(|error| io_reason("检查目录", error))?;
        if is_link_like(&metadata) {
            return Err("路径包含链接或重解析点".into());
        }
        if !metadata.is_dir() {
            return Err("路径包含非目录".into());
        }
    }
    directory_identity(root)
}

fn validate_flag(root: &Path) -> Result<FileProof, BeginError> {
    let proof = file_proof(&root.join(PORTABLE_FLAG)).map_err(invalid)?;
    if proof.len != 0 {
        return Err(invalid("便携标记不是空文件"));
    }
    Ok(proof)
}

fn validate_old_files(root: &Path, root_id: FileIdentity) -> Result<Vec<FileProof>, BeginError> {
    PAYLOAD_FILES
        .iter()
        .map(|name| {
            let proof = file_proof(&root.join(name)).map_err(invalid)?;
            if proof.identity.volume != root_id.volume {
                return Err(invalid("原文件不在同一文件系统"));
            }
            Ok(proof)
        })
        .collect()
}

fn validate_new_package(root: &Path, root_id: FileIdentity) -> Result<Vec<FileProof>, BeginError> {
    let mut found = HashSet::new();
    let entries = fs::read_dir(root).map_err(|error| invalid(io_reason("读取新目录", error)))?;
    for entry in entries {
        let entry = entry.map_err(|error| invalid(io_reason("读取新目录", error)))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("新目录包含未知内容"))?;
        if !is_package_name(&name) || !found.insert(name) {
            return Err(invalid("新目录包含未知内容"));
        }
    }
    if found.len() != PAYLOAD_FILES.len() + 1 {
        return Err(invalid("新目录内容不完整"));
    }
    let flag = validate_flag(root)?;
    if flag.identity.volume != root_id.volume {
        return Err(invalid("新目录文件不在同一文件系统"));
    }
    let payload = PAYLOAD_FILES
        .iter()
        .map(|name| {
            let proof = file_proof(&root.join(name)).map_err(invalid)?;
            if proof.identity.volume != root_id.volume {
                return Err(invalid("新目录文件不在同一文件系统"));
            }
            Ok(proof)
        })
        .collect::<Result<Vec<_>, BeginError>>()?;
    Ok(payload)
}

fn validate_backup_name(name: &str) -> Result<(), BeginError> {
    if !name.starts_with(BACKUP_PREFIX)
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
    {
        return Err(invalid("备份目录名不正确"));
    }
    Ok(())
}

fn is_package_name(name: &str) -> bool {
    PAYLOAD_FILES.contains(&name) || name == PORTABLE_FLAG
}

fn is_ancestor(ancestor_id: FileIdentity, candidate: &Path) -> bool {
    candidate.ancestors().any(|path| {
        if path.as_os_str().is_empty() {
            return false;
        }
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return false;
        };
        inspect_path_identity(path, &metadata)
            .ok()
            .is_some_and(|(identity, _)| identity == ancestor_id)
    })
}

fn file_proof(path: &Path) -> Result<FileProof, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_reason("检查文件", error))?;
    check_regular_metadata(&metadata)?;
    let (identity, links) = inspect_path_identity(path, &metadata)?;
    if links != 1 {
        return Err("文件存在硬链接或链接数不可确认".into());
    }
    let len = metadata.len();
    let digest = fingerprint(path, identity)?;
    let after = fs::symlink_metadata(path).map_err(|error| io_reason("复查文件", error))?;
    check_regular_metadata(&after)?;
    if inspect_path_identity(path, &after)?.0 != identity || after.len() != len {
        return Err("文件在校验期间发生变化".into());
    }
    Ok(FileProof {
        identity,
        len,
        digest,
    })
}

fn verify_proof(path: &Path, expected: FileProof) -> Result<(), String> {
    let actual = file_proof(path)?;
    if actual != expected {
        return Err("文件校验不一致".into());
    }
    Ok(())
}

fn check_regular_metadata(metadata: &Metadata) -> Result<(), String> {
    if is_link_like(metadata) {
        return Err("文件是链接或重解析点".into());
    }
    if !metadata.is_file() {
        return Err("目标不是普通文件".into());
    }
    Ok(())
}

fn fingerprint(path: &Path, expected: FileIdentity) -> Result<u64, String> {
    let mut file = File::open(path).map_err(|error| io_reason("读取文件", error))?;
    let metadata = file
        .metadata()
        .map_err(|error| io_reason("读取文件属性", error))?;
    check_regular_metadata(&metadata)?;
    let (identity, links) = inspect_open_identity(&file)?;
    if identity != expected || links != 1 {
        return Err("文件身份发生变化".into());
    }
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| io_reason("读取文件", error))?;
        if count == 0 {
            break;
        }
        for byte in &buffer[..count] {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    Ok(hash)
}

fn directory_identity(path: &Path) -> Result<FileIdentity, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_reason("检查目录", error))?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err("目录不是普通目录".into());
    }
    inspect_path_identity(path, &metadata).map(|(identity, _)| identity)
}

fn io_reason(action: &str, error: io::Error) -> String {
    let detail = match error.kind() {
        io::ErrorKind::NotFound => "文件或目录不存在",
        io::ErrorKind::PermissionDenied => "权限不足",
        io::ErrorKind::AlreadyExists => "目标已存在",
        io::ErrorKind::InvalidInput => "路径或输入无效",
        _ => "系统操作失败",
    };
    format!("{action}失败：{detail}")
}

#[cfg(windows)]
fn is_link_like(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link_like(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(windows)]
fn inspect_path_identity(path: &Path, metadata: &Metadata) -> Result<(FileIdentity, u32), String> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, OPEN_EXISTING,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
    if metadata.is_dir() {
        flags |= FILE_FLAG_BACKUP_SEMANTICS;
    }
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map_err(|error| windows_io_reason("打开文件属性", error))?;
    let file = unsafe { File::from_raw_handle(handle.0) };
    let info = handle_info(HANDLE(file.as_raw_handle()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err("文件是链接或重解析点".into());
    }
    Ok((
        FileIdentity {
            volume: u64::from(info.dwVolumeSerialNumber),
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        },
        info.nNumberOfLinks,
    ))
}

#[cfg(unix)]
fn inspect_path_identity(_path: &Path, metadata: &Metadata) -> Result<(FileIdentity, u32), String> {
    use std::os::unix::fs::MetadataExt;
    let links = u32::try_from(metadata.nlink()).map_err(|_| "链接数不可确认")?;
    Ok((
        FileIdentity {
            volume: metadata.dev(),
            index: metadata.ino(),
        },
        links,
    ))
}

#[cfg(windows)]
fn inspect_open_identity(file: &File) -> Result<(FileIdentity, u32), String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;

    let info = handle_info(HANDLE(file.as_raw_handle()))?;
    Ok((
        FileIdentity {
            volume: u64::from(info.dwVolumeSerialNumber),
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        },
        info.nNumberOfLinks,
    ))
}

#[cfg(windows)]
fn handle_info(
    handle: windows::Win32::Foundation::HANDLE,
) -> Result<windows::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION, String> {
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }
        .map_err(|error| windows_io_reason("读取文件标识", error))?;
    Ok(info)
}

#[cfg(windows)]
fn windows_io_reason(action: &str, error: windows::core::Error) -> String {
    let code = error.code().0 as u32;
    let raw = if code & 0xffff_0000 == 0x8007_0000 {
        code & 0x0000_ffff
    } else {
        code
    };
    io_reason(action, io::Error::from_raw_os_error(raw as i32))
}

#[cfg(unix)]
fn inspect_open_identity(file: &File) -> Result<(FileIdentity, u32), String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file
        .metadata()
        .map_err(|error| io_reason("读取文件属性", error))?;
    let links = u32::try_from(metadata.nlink()).map_err(|_| "链接数不可确认")?;
    Ok((
        FileIdentity {
            volume: metadata.dev(),
            index: metadata.ino(),
        },
        links,
    ))
}

#[cfg(windows)]
fn validate_local_absolute(path: &Path) -> Result<(), BeginError> {
    use std::os::windows::ffi::OsStrExt;

    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.len() < 4 || wide.contains(&0) {
        return Err(invalid("路径必须是本机绝对路径"));
    }
    if !matches!(wide[0], 0x41..=0x5A | 0x61..=0x7A)
        || wide[1] != b':' as u16
        || (wide[2] != b'\\' as u16 && wide[2] != b'/' as u16)
    {
        return Err(invalid("路径必须是本机绝对路径"));
    }
    if wide[3] == b'\\' as u16
        || wide[3] == b'/' as u16
        || wide[wide.len() - 1] == b'\\' as u16
        || wide[wide.len() - 1] == b'/' as u16
    {
        return Err(invalid("路径包含目录穿越或非规范片段"));
    }
    let mut start = 3;
    for (index, &character) in wide.iter().enumerate().skip(3) {
        if character == b'\\' as u16 || character == b'/' as u16 {
            if index == start || !valid_windows_component(&wide[start..index]) {
                return Err(invalid("路径包含目录穿越或非规范片段"));
            }
            start = index + 1;
        }
    }
    if start == wide.len() || !valid_windows_component(&wide[start..]) {
        return Err(invalid("路径包含目录穿越或非规范片段"));
    }
    Ok(())
}

#[cfg(windows)]
fn valid_windows_component(part: &[u16]) -> bool {
    if part.is_empty()
        || matches!(part.last(), Some(&ch) if ch == b'.' as u16 || ch == b' ' as u16)
        || part.iter().any(|&ch| {
            ch == 0 || ch < 0x20 || matches!(ch, 0x3a | 0x3c | 0x3e | 0x22 | 0x7c | 0x3f | 0x2a)
        })
    {
        return false;
    }
    !is_reserved_device_name(part)
}

#[cfg(windows)]
fn is_reserved_device_name(part: &[u16]) -> bool {
    let mut stem_end = part
        .iter()
        .position(|&ch| ch == b'.' as u16)
        .unwrap_or(part.len());
    while stem_end > 0 && matches!(part[stem_end - 1], ch if ch == b'.' as u16 || ch == b' ' as u16)
    {
        stem_end -= 1;
    }
    let stem = &part[..stem_end];
    let eq_ascii = |expected: &[u8]| {
        stem.len() == expected.len()
            && stem
                .iter()
                .zip(expected)
                .all(|(&ch, &byte)| ch < 0x80 && (ch as u8).eq_ignore_ascii_case(&byte))
    };
    eq_ascii(b"CON")
        || eq_ascii(b"PRN")
        || eq_ascii(b"AUX")
        || eq_ascii(b"NUL")
        || eq_ascii(b"CLOCK$")
        || eq_ascii(b"CONIN$")
        || eq_ascii(b"CONOUT$")
        || (stem.len() == 4
            && (stem[..3]
                .iter()
                .zip(b"COM".iter())
                .all(|(&ch, &byte)| ch < 0x80 && (ch as u8).eq_ignore_ascii_case(&byte))
                || stem[..3]
                    .iter()
                    .zip(b"LPT".iter())
                    .all(|(&ch, &byte)| ch < 0x80 && (ch as u8).eq_ignore_ascii_case(&byte)))
            && matches!(stem[3], 0x31..=0x39 | 0x00b9 | 0x00b2 | 0x00b3))
}

#[cfg(unix)]
fn validate_local_absolute(path: &Path) -> Result<(), BeginError> {
    use std::os::unix::ffi::OsStrExt;

    let bytes = path.as_os_str().as_encoded_bytes();
    if !bytes.starts_with(b"/") || bytes.starts_with(b"//") || bytes.contains(&0) || bytes == b"/" {
        return Err(invalid("路径必须是本机绝对路径"));
    }
    if bytes[1..]
        .split(|&byte| byte == b'/')
        .any(|part| part.is_empty() || part == b"." || part == b"..")
    {
        return Err(invalid("路径包含目录穿越或非规范片段"));
    }
    Ok(())
}

#[cfg(windows)]
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};

    let from: Vec<u16> = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let to: Vec<u16> = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(|error| {
        let code = error.code().0 as u32;
        let raw = if code & 0xffff_0000 == 0x8007_0000 {
            code & 0x0000_ffff
        } else {
            code
        };
        io::Error::from_raw_os_error(raw as i32)
    })
}

#[cfg(target_os = "linux")]
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::{c_char, c_int, CString};
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn renameat2(
            olddirfd: c_int,
            oldpath: *const c_char,
            newdirfd: c_int,
            newpath: *const c_char,
            flags: u32,
        ) -> c_int;
    }
    const AT_FDCWD: c_int = -100;
    const RENAME_NOREPLACE: u32 = 1;
    let from = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let to = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let result = unsafe {
        renameat2(
            AT_FDCWD,
            from.as_ptr(),
            AT_FDCWD,
            to.as_ptr(),
            RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::{c_char, c_int, CString};
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> c_int;
    }
    const RENAME_EXCL: u32 = 0x0000_0004;
    let from = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let to = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let result = unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    match fs::symlink_metadata(to) {
        Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::hard_link(from, to)?;
    if let Err(error) = fs::remove_file(from) {
        let _ = fs::remove_file(to);
        return Err(error);
    }
    Ok(())
}
