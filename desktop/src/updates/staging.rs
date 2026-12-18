use std::fmt;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

pub const MAX_ARTIFACT_BYTES: u64 = 536_870_912;
const MAX_ATTEMPTS: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArtifactKind {
    Installer,
    Portable,
}

impl ArtifactKind {
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Installer => "UM2API-Setup-x64.exe",
            Self::Portable => "UM2API-Windows-x64.zip",
        }
    }
}

#[derive(Debug)]
pub enum StagingError {
    InvalidLimit,
    InvalidExpectedLength,
    InvalidParent,
    ParentUnavailable,
    UnsafeParent,
    UnsafeDirectory,
    CollisionExhausted,
    ExistingTarget,
    SizeMismatch {
        expected: u64,
        actual: u64,
    },
    HardLink,
    IdentityChanged,
    CleanupFailed {
        reason: Box<StagingError>,
        cleanup: CleanupError,
    },
    Io(io::Error),
}

impl fmt::Display for StagingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLimit => write!(formatter, "暂存大小上限无效"),
            Self::InvalidExpectedLength => write!(formatter, "期望下载长度无效"),
            Self::InvalidParent => write!(formatter, "暂存父路径不可信"),
            Self::ParentUnavailable => write!(formatter, "暂存父目录不可用"),
            Self::UnsafeParent => write!(formatter, "暂存父链包含链接或重解析点"),
            Self::UnsafeDirectory => write!(formatter, "暂存目录不安全"),
            Self::CollisionExhausted => write!(formatter, "无法创建唯一暂存目录"),
            Self::ExistingTarget => write!(formatter, "目标文件已经存在"),
            Self::SizeMismatch { expected, actual } => {
                write!(
                    formatter,
                    "下载长度不匹配：期望 {expected} 字节，实际 {actual} 字节"
                )
            }
            Self::HardLink => write!(formatter, "暂存文件存在硬链接"),
            Self::IdentityChanged => write!(formatter, "暂存路径身份已经变化"),
            Self::CleanupFailed { reason, cleanup } => {
                write!(formatter, "{reason}；清理也失败：{cleanup}")
            }
            Self::Io(error) => write!(formatter, "暂存文件操作失败：{error}"),
        }
    }
}

impl std::error::Error for StagingError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::CleanupFailed { reason, .. } => Some(reason),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub enum CleanupError {
    UnsafeParent,
    IdentityChanged,
    HardLink,
    Io(io::Error),
}

impl fmt::Display for CleanupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsafeParent => write!(formatter, "清理时暂存父链不可信"),
            Self::IdentityChanged => write!(formatter, "清理时暂存路径身份已经变化"),
            Self::HardLink => write!(formatter, "清理时暂存文件存在硬链接"),
            Self::Io(error) => write!(formatter, "清理暂存内容失败：{error}"),
        }
    }
}

impl std::error::Error for CleanupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

pub type CleanupResult = Result<(), CleanupError>;

#[derive(Debug)]
pub struct FinishError {
    pub reason: StagingError,
    pub cleanup: CleanupResult,
}

impl fmt::Display for FinishError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.cleanup {
            Ok(()) => write!(formatter, "{}；暂存内容已清理", self.reason),
            Err(cleanup) => write!(formatter, "{}；清理也失败：{cleanup}", self.reason),
        }
    }
}

impl std::error::Error for FinishError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.reason)
    }
}

struct Inner {
    file: Option<File>,
    kind: ArtifactKind,
    written: u64,
    limit: u64,
    location: platform::Location,
}

pub struct StagedDownload {
    inner: Option<Inner>,
}

pub struct CompletedDownload {
    inner: Option<Inner>,
}

impl fmt::Debug for CompletedDownload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.inner.as_ref() {
            Some(inner) => formatter
                .debug_struct("CompletedDownload")
                .field("kind", &inner.kind)
                .field("written", &inner.written)
                .finish_non_exhaustive(),
            None => formatter.write_str("CompletedDownload(consumed)"),
        }
    }
}

impl StagedDownload {
    pub fn create(parent: &Path, kind: ArtifactKind, limit: u64) -> Result<Self, StagingError> {
        Self::create_with_hooks(parent, kind, limit, random_token, |_| {})
    }

    fn create_with_hooks<N, H>(
        parent: &Path,
        kind: ArtifactKind,
        limit: u64,
        mut next_token: N,
        after_directory: H,
    ) -> Result<Self, StagingError>
    where
        N: FnMut() -> io::Result<[u8; 16]>,
        H: FnOnce(&Path),
    {
        Self::create_with_internal_hooks(
            parent,
            kind,
            limit,
            &mut next_token,
            after_directory,
            platform::create_file,
            || Ok(()),
            |_| Ok(()),
            |_| Ok(()),
        )
    }

    fn create_with_internal_hooks<N, H, C, P, D, O>(
        parent: &Path,
        kind: ArtifactKind,
        limit: u64,
        mut next_token: N,
        after_directory: H,
        create_file: C,
        prepare_file: P,
        mut after_create_directory: D,
        mut after_open_directory: O,
    ) -> Result<Self, StagingError>
    where
        N: FnMut() -> io::Result<[u8; 16]>,
        H: FnOnce(&Path),
        C: FnOnce(&Path) -> Result<File, StagingError>,
        P: FnOnce() -> Result<(), StagingError>,
        D: FnMut(&Path) -> Result<(), StagingError>,
        O: FnMut(&Path) -> Result<(), StagingError>,
    {
        if limit == 0 || limit > MAX_ARTIFACT_BYTES {
            return Err(StagingError::InvalidLimit);
        }
        let parent_paths = platform::parent_chain_paths(parent)?;
        let parent_handles = platform::open_parent_chain(&parent_paths)?;
        let mut attempts = 0;
        while attempts < MAX_ATTEMPTS {
            attempts += 1;
            let token = next_token().map_err(StagingError::Io)?;
            let directory_name = format!("um2api-update-{}", hex(&token));
            let directory = parent_paths
                .last()
                .expect("父链至少包含卷根")
                .join(directory_name);
            match platform::create_directory(
                &parent_paths,
                &parent_handles,
                directory,
                &mut after_create_directory,
                &mut after_open_directory,
            ) {
                Err(platform::CreateDirectoryError::Collision) => continue,
                Err(platform::CreateDirectoryError::Staging(error)) => {
                    return Err(error);
                }
                Err(platform::CreateDirectoryError::CleanupFailed { reason, cleanup }) => {
                    return Err(StagingError::CleanupFailed {
                        reason: Box::new(reason),
                        cleanup,
                    });
                }
                Ok(mut location) => {
                    let file_path = location.file_path(kind.file_name());
                    after_directory(&location.directory_path);
                    #[cfg(unix)]
                    if let Err(reason) = location.verify_parent_chain() {
                        return Err(creation_failure(&mut location, &mut None, reason));
                    }
                    #[cfg(target_os = "linux")]
                    let create_path = match location.creation_path(kind.file_name()) {
                        Ok(path) => path,
                        Err(reason) => {
                            return Err(creation_failure(&mut location, &mut None, reason));
                        }
                    };
                    #[cfg(not(target_os = "linux"))]
                    let create_path = file_path.clone();
                    let mut file = match create_file(&create_path) {
                        Ok(file) => Some(file),
                        Err(reason) => {
                            return Err(creation_failure(&mut location, &mut None, reason));
                        }
                    };
                    #[cfg(target_os = "linux")]
                    {
                        location.file_path = file_path.clone();
                    }
                    #[cfg(target_os = "linux")]
                    if let Err(reason) = location.verify_created_file(
                        &file_path,
                        file.as_ref().expect("刚创建的暂存文件仍然有效"),
                    ) {
                        return Err(creation_failure(&mut location, &mut file, reason));
                    }
                    if let Err(reason) = location.prepare_file(
                        file_path,
                        file.as_ref().expect("刚创建的暂存文件仍然有效"),
                        prepare_file,
                    ) {
                        return Err(creation_failure(&mut location, &mut file, reason));
                    }
                    return Ok(Self {
                        inner: Some(Inner {
                            file,
                            kind,
                            written: 0,
                            limit,
                            location,
                        }),
                    });
                }
            }
        }
        Err(StagingError::CollisionExhausted)
    }

    #[cfg(test)]
    pub(crate) fn create_with_test_hooks<N, H>(
        parent: &Path,
        kind: ArtifactKind,
        limit: u64,
        next_token: N,
        after_directory: H,
    ) -> Result<Self, StagingError>
    where
        N: FnMut() -> io::Result<[u8; 16]>,
        H: FnOnce(&Path),
    {
        Self::create_with_hooks(parent, kind, limit, next_token, after_directory)
    }

    #[cfg(test)]
    pub(crate) fn create_with_test_operation_hooks<N, H, C, P>(
        parent: &Path,
        kind: ArtifactKind,
        limit: u64,
        next_token: N,
        after_directory: H,
        create_file: C,
        prepare_file: P,
    ) -> Result<Self, StagingError>
    where
        N: FnMut() -> io::Result<[u8; 16]>,
        H: FnOnce(&Path),
        C: FnOnce(&Path) -> Result<File, StagingError>,
        P: FnOnce() -> Result<(), StagingError>,
    {
        Self::create_with_internal_hooks(
            parent,
            kind,
            limit,
            next_token,
            after_directory,
            create_file,
            prepare_file,
            |_| Ok(()),
            |_| Ok(()),
        )
    }

    #[cfg(test)]
    pub(crate) fn create_with_test_directory_hooks<N, H, D, O>(
        parent: &Path,
        kind: ArtifactKind,
        limit: u64,
        next_token: N,
        after_directory: H,
        after_create_directory: D,
        after_open_directory: O,
    ) -> Result<Self, StagingError>
    where
        N: FnMut() -> io::Result<[u8; 16]>,
        H: FnOnce(&Path),
        D: FnMut(&Path) -> Result<(), StagingError>,
        O: FnMut(&Path) -> Result<(), StagingError>,
    {
        Self::create_with_internal_hooks(
            parent,
            kind,
            limit,
            next_token,
            after_directory,
            platform::create_file,
            || Ok(()),
            after_create_directory,
            after_open_directory,
        )
    }

    pub fn cancel(mut self) -> CleanupResult {
        let mut inner = self
            .inner
            .take()
            .ok_or_else(|| CleanupError::Io(io::Error::other("暂存下载已经结束")))?;
        cleanup(&mut inner)
    }

    pub fn finish(mut self, expected_len: u64) -> Result<CompletedDownload, FinishError> {
        let mut inner = match self.inner.take() {
            Some(inner) => inner,
            None => {
                return Err(FinishError {
                    reason: StagingError::Io(io::Error::other("暂存下载已经结束")),
                    cleanup: Ok(()),
                });
            }
        };
        let result = finish_inner(&mut inner, expected_len);
        match result {
            Ok(()) => Ok(CompletedDownload { inner: Some(inner) }),
            Err(reason) => {
                let cleanup = cleanup(&mut inner);
                Err(FinishError { reason, cleanup })
            }
        }
    }
}

impl Write for StagedDownload {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let inner = self
            .inner
            .as_mut()
            .ok_or_else(|| io::Error::other("暂存下载已经结束"))?;
        let file = inner
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("暂存文件已经关闭"))?;
        write_checked(file, &mut inner.written, inner.limit, buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner
            .as_mut()
            .ok_or_else(|| io::Error::other("暂存下载已经结束"))?
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("暂存文件已经关闭"))?
            .flush()
    }
}

impl CompletedDownload {
    pub fn path(&self) -> &Path {
        &self
            .inner
            .as_ref()
            .expect("完成结果仍然有效")
            .location
            .file_path
    }

    pub fn kind(&self) -> ArtifactKind {
        self.inner.as_ref().expect("完成结果仍然有效").kind
    }

    pub fn len(&self) -> u64 {
        self.inner.as_ref().expect("完成结果仍然有效").written
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn cleanup(mut self) -> CleanupResult {
        let mut inner = self
            .inner
            .take()
            .ok_or_else(|| CleanupError::Io(io::Error::other("完成结果已经结束")))?;
        cleanup(&mut inner)
    }
}

impl Drop for StagedDownload {
    fn drop(&mut self) {
        if let Some(mut inner) = self.inner.take() {
            let _ = cleanup(&mut inner);
        }
    }
}

impl Drop for CompletedDownload {
    fn drop(&mut self) {
        if let Some(mut inner) = self.inner.take() {
            let _ = cleanup(&mut inner);
        }
    }
}

fn finish_inner(inner: &mut Inner, expected_len: u64) -> Result<(), StagingError> {
    if expected_len == 0 || expected_len > MAX_ARTIFACT_BYTES || expected_len > inner.limit {
        return Err(StagingError::InvalidExpectedLength);
    }
    let file = inner
        .file
        .as_mut()
        .ok_or_else(|| StagingError::Io(io::Error::other("暂存文件已经关闭")))?;
    file.flush().map_err(|error| {
        StagingError::Io(io::Error::other(format!("刷新暂存文件失败：{error}")))
    })?;
    file.sync_all().map_err(|error| {
        StagingError::Io(io::Error::other(format!("同步暂存文件失败：{error}")))
    })?;
    let actual = inner.location.verify_file(file)?;
    if inner.written != expected_len || actual != expected_len {
        return Err(StagingError::SizeMismatch {
            expected: expected_len,
            actual,
        });
    }
    Ok(())
}

fn cleanup(inner: &mut Inner) -> CleanupResult {
    inner.location.cleanup(&mut inner.file)
}

fn creation_failure(
    location: &mut platform::Location,
    file: &mut Option<File>,
    reason: StagingError,
) -> StagingError {
    match location.cleanup(file) {
        Ok(()) => reason,
        Err(cleanup) => StagingError::CleanupFailed {
            reason: Box::new(reason),
            cleanup,
        },
    }
}

fn write_checked<W: Write>(
    writer: &mut W,
    written: &mut u64,
    limit: u64,
    buffer: &[u8],
) -> io::Result<usize> {
    let remaining = limit
        .checked_sub(*written)
        .ok_or_else(|| io::Error::other("暂存下载已经超过上限"))?;
    if buffer.len() as u64 > remaining {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "下载超过暂存上限",
        ));
    }
    if buffer.is_empty() {
        return Ok(0);
    }
    let count = writer.write(buffer)?;
    if count == 0 {
        return Err(io::Error::new(io::ErrorKind::WriteZero, "暂存文件未能写入"));
    }
    if count > buffer.len() {
        return Err(io::Error::other("暂存文件返回了无效写入长度"));
    }
    *written = written
        .checked_add(count as u64)
        .ok_or_else(|| io::Error::other("暂存长度溢出"))?;
    Ok(count)
}

#[cfg(test)]
pub(crate) fn simulate_write<W: Write>(
    writer: &mut W,
    written: &mut u64,
    limit: u64,
    buffer: &[u8],
) -> io::Result<usize> {
    write_checked(writer, written, limit, buffer)
}

#[cfg(test)]
pub(crate) fn create_platform_file(path: &Path) -> Result<File, StagingError> {
    platform::create_file(path)
}

#[cfg(windows)]
pub(super) fn hold_directories(
    parent: &Path,
) -> Result<Vec<std::os::windows::io::OwnedHandle>, StagingError> {
    platform::open_parent_chain(&platform::parent_chain_paths(parent)?)
}

#[cfg(windows)]
pub(super) fn secure_directory(path: &Path) -> io::Result<()> {
    platform::harden_private_directory(path).map_err(|_| io::ErrorKind::PermissionDenied.into())
}

#[cfg(windows)]
pub(super) fn validate_handoff_file(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    let info =
        platform::handle_info(file.as_raw_handle()).map_err(|_| io::ErrorKind::PermissionDenied)?;
    if platform::is_reparse(&info) || platform::is_directory(&info) || info.nNumberOfLinks != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn delete_handoff_file(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    validate_handoff_file(file)?;
    platform::mark_delete(file.as_raw_handle()).map_err(|_| io::ErrorKind::PermissionDenied.into())
}

fn random_token() -> io::Result<[u8; 16]> {
    let mut token = [0u8; 16];
    getrandom::getrandom(&mut token).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(token)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

#[cfg(windows)]
pub(crate) use platform::create_locked_directory;

#[cfg(windows)]
pub(super) use platform::{create_helper_directory, remove_helper_directory};

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::path::{Component, Path, PathBuf, Prefix};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, HANDLE,
    };
    use windows::Win32::Security::Authorization::{SetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        AddAccessAllowedAce, GetTokenInformation, InitializeAcl, TokenUser, ACL, ACL_REVISION,
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FileDispositionInfoEx, GetFileInformationByHandle, SetFileInformationByHandle,
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAGS_AND_ATTRIBUTES,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TRAVERSE, OPEN_EXISTING, SYNCHRONIZE,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use super::{CleanupError, CleanupResult, StagingError};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Identity {
        volume: u32,
        high: u32,
        low: u32,
    }

    impl Identity {
        fn from_info(info: &BY_HANDLE_FILE_INFORMATION) -> Self {
            Self {
                volume: info.dwVolumeSerialNumber,
                high: info.nFileIndexHigh,
                low: info.nFileIndexLow,
            }
        }
    }

    struct ChainEntry {
        path: PathBuf,
        handle: Option<OwnedHandle>,
        identity: Identity,
    }

    pub(super) struct Location {
        pub(super) file_path: PathBuf,
        pub(super) directory_path: PathBuf,
        chain: Vec<ChainEntry>,
        file_identity: Option<Identity>,
    }

    pub(super) enum CreateDirectoryError {
        Collision,
        Staging(StagingError),
        CleanupFailed {
            reason: StagingError,
            cleanup: CleanupError,
        },
    }

    pub(super) fn parent_chain_paths(parent: &Path) -> Result<Vec<PathBuf>, StagingError> {
        if !parent.is_absolute() {
            return Err(StagingError::InvalidParent);
        }
        let mut components = parent.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(StagingError::InvalidParent);
        };
        if !matches!(prefix.kind(), Prefix::Disk(_)) {
            return Err(StagingError::InvalidParent);
        }
        if !matches!(components.next(), Some(Component::RootDir)) {
            return Err(StagingError::InvalidParent);
        }
        let mut current = PathBuf::from(prefix.as_os_str());
        current.push("\\");
        let mut paths = vec![current.clone()];
        for component in components {
            let Component::Normal(name) = component else {
                return Err(StagingError::InvalidParent);
            };
            validate_component(name)?;
            current.push(name);
            paths.push(current.clone());
        }
        if paths
            .iter()
            .any(|path| path.as_os_str().encode_wide().any(|unit| unit == 0))
        {
            return Err(StagingError::InvalidParent);
        }
        Ok(paths)
    }

    fn validate_component(name: &std::ffi::OsStr) -> Result<(), StagingError> {
        let units: Vec<u16> = name.encode_wide().collect();
        if units.is_empty() {
            return Err(StagingError::InvalidParent);
        }
        if units.iter().any(|&unit| {
            unit < 0x20 || matches!(unit, 0x22 | 0x2a | 0x2f | 0x3a | 0x3c | 0x3e | 0x3f | 0x7c)
        }) {
            return Err(StagingError::InvalidParent);
        }
        if matches!(units.last(), Some(0x2e | 0x20)) {
            return Err(StagingError::InvalidParent);
        }
        let stem_end = units
            .iter()
            .position(|&unit| unit == 0x2e)
            .unwrap_or(units.len());
        let stem: String = units[..stem_end]
            .iter()
            .map(|&unit| char::from_u32(u32::from(unit)).unwrap_or('\0'))
            .flat_map(char::to_uppercase)
            .collect();
        let reserved = matches!(
            stem.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        );
        if reserved {
            return Err(StagingError::InvalidParent);
        }
        Ok(())
    }

    pub(super) fn open_parent_chain(paths: &[PathBuf]) -> Result<Vec<OwnedHandle>, StagingError> {
        let mut handles = Vec::with_capacity(paths.len());
        for path in paths {
            let handle = open_directory(path, false, false).map_err(|error| {
                if error.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                    || error.code() == ERROR_PATH_NOT_FOUND.to_hresult()
                {
                    StagingError::ParentUnavailable
                } else {
                    StagingError::Io(io_error(error))
                }
            })?;
            let info = handle_info(handle.as_raw_handle())?;
            if is_reparse(&info) {
                return Err(StagingError::UnsafeParent);
            }
            if !is_directory(&info) {
                return Err(StagingError::InvalidParent);
            }
            handles.push(handle);
        }
        Ok(handles)
    }

    #[repr(C)]
    struct NtObjectAttributes {
        length: u32,
        root_directory: windows::Win32::Foundation::HANDLE,
        object_name: *const windows::Win32::Foundation::UNICODE_STRING,
        attributes: u32,
        security_descriptor: *const c_void,
        security_quality_of_service: *const c_void,
    }

    #[repr(C)]
    struct NtIoStatusBlock {
        status: usize,
        information: usize,
    }

    struct NtUnicodePath {
        value: windows::Win32::Foundation::UNICODE_STRING,
    }

    impl Drop for NtUnicodePath {
        fn drop(&mut self) {
            unsafe {
                windows::Win32::System::WindowsProgramming::RtlFreeUnicodeString(&mut self.value);
            }
        }
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtCreateFile(
            file_handle: *mut windows::Win32::Foundation::HANDLE,
            desired_access: u32,
            object_attributes: *const NtObjectAttributes,
            io_status_block: *mut NtIoStatusBlock,
            allocation_size: *const i64,
            file_attributes: u32,
            share_access: u32,
            create_disposition: u32,
            create_options: u32,
            ea_buffer: *const c_void,
            ea_length: u32,
        ) -> windows::Win32::Foundation::NTSTATUS;
        fn RtlDosPathNameToNtPathName_U(
            dos_file_name: PCWSTR,
            nt_file_name: *mut windows::Win32::Foundation::UNICODE_STRING,
            file_part: *mut *mut u16,
            relative_name: *mut c_void,
        ) -> u8;
    }

    /// 创建时就取得不可改名的目录句柄，避免先创建再打开时锁住外部替换的空目录。
    pub(crate) fn create_locked_directory(path: &Path) -> io::Result<OwnedHandle> {
        create_pinned_directory(path, true)
    }

    pub(crate) fn create_helper_directory(path: &Path) -> io::Result<OwnedHandle> {
        // 子进程也要打开该目录并阻止改名，所以交接期间不申请删除权限。
        create_pinned_directory(path, false)
    }

    pub(crate) fn remove_helper_directory(
        path: &Path,
        mut pins: Vec<OwnedHandle>,
    ) -> io::Result<()> {
        fn identity(dir: &OwnedHandle) -> io::Result<Identity> {
            let info =
                handle_info(dir.as_raw_handle()).map_err(|_| io::ErrorKind::PermissionDenied)?;
            if !is_directory(&info) || is_reparse(&info) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(Identity::from_info(&info))
        }
        let leaf = pins.pop().ok_or(io::ErrorKind::InvalidInput)?;
        let original = identity(&leaf)?;
        // 先留一个允许删除的观察句柄，直到删除结束都不能复用原目录的文件 ID。
        // 祖先保持锁定，换取删除权限后只处置核对过的句柄。
        let witness = open_directory(path, false, true).map_err(io_error)?;
        if identity(&witness)? != original {
            return Err(io::ErrorKind::InvalidData.into());
        }
        drop(leaf);
        let target = open_directory(path, true, false).map_err(io_error)?;
        if identity(&target)? != original {
            return Err(io::ErrorKind::InvalidData.into());
        }
        mark_delete(target.as_raw_handle()).map_err(|_| io::ErrorKind::PermissionDenied.into())
    }

    fn create_pinned_directory(path: &Path, delete_access: bool) -> io::Result<OwnedHandle> {
        use windows::Win32::Foundation::{
            RtlNtStatusToDosError, HANDLE, STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_EXISTS,
            UNICODE_STRING,
        };
        use windows::Win32::Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
            FILE_SHARE_WRITE, SYNCHRONIZE,
        };

        const OBJ_CASE_INSENSITIVE: u32 = 0x40;
        const FILE_CREATE: u32 = 2;
        const FILE_DIRECTORY_FILE: u32 = 0x1;
        const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;

        let wide = wide_path(path);
        if wide[..wide.len() - 1].contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut nt_path = UNICODE_STRING::default();
        let converted = unsafe {
            RtlDosPathNameToNtPathName_U(
                PCWSTR(wide.as_ptr()),
                &mut nt_path,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if converted == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "无法转换新建目录路径",
            ));
        }
        let nt_path = NtUnicodePath { value: nt_path };
        let object_attributes = NtObjectAttributes {
            length: std::mem::size_of::<NtObjectAttributes>() as u32,
            root_directory: HANDLE(std::ptr::null_mut()),
            object_name: &nt_path.value,
            attributes: OBJ_CASE_INSENSITIVE,
            security_descriptor: std::ptr::null(),
            security_quality_of_service: std::ptr::null(),
        };
        let mut handle = HANDLE(std::ptr::null_mut());
        let mut io_status = NtIoStatusBlock {
            status: 0,
            information: 0,
        };
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0 | if delete_access { DELETE.0 } else { 0 },
                &object_attributes,
                &mut io_status,
                std::ptr::null(),
                FILE_ATTRIBUTE_DIRECTORY.0,
                FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0,
                FILE_CREATE,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                std::ptr::null(),
                0,
            )
        };
        if status == STATUS_OBJECT_NAME_COLLISION || status == STATUS_OBJECT_NAME_EXISTS {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if status.0 < 0 {
            let win32 = unsafe { RtlNtStatusToDosError(status) };
            return Err(io::Error::from_raw_os_error(win32 as i32));
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(handle.0 as RawHandle) })
    }

    pub(super) fn create_directory<D, O>(
        parent_paths: &[PathBuf],
        parents: &[OwnedHandle],
        directory: PathBuf,
        after_create_directory: &mut D,
        after_open_directory: &mut O,
    ) -> Result<Location, CreateDirectoryError>
    where
        D: FnMut(&Path) -> Result<(), StagingError>,
        O: FnMut(&Path) -> Result<(), StagingError>,
    {
        let handle = match super::create_locked_directory(&directory) {
            Ok(handle) => handle,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(CreateDirectoryError::Collision);
            }
            Err(error) => {
                return Err(CreateDirectoryError::Staging(StagingError::Io(error)));
            }
        };
        let info = match handle_info(handle.as_raw_handle()) {
            Ok(info) => info,
            Err(reason) => {
                return Err(CreateDirectoryError::CleanupFailed {
                    reason,
                    cleanup: unconfirmed_cleanup(),
                });
            }
        };
        if is_reparse(&info) || !is_directory(&info) {
            return Err(CreateDirectoryError::CleanupFailed {
                reason: StagingError::UnsafeDirectory,
                cleanup: CleanupError::IdentityChanged,
            });
        }
        let identity = Identity::from_info(&info);
        if let Err(reason) = after_create_directory(&directory) {
            return Err(cleanup_after_open_failure(&handle, identity, reason));
        }
        if let Err(reason) = after_open_directory(&directory) {
            return Err(cleanup_after_open_failure(&handle, identity, reason));
        }
        if let Err(reason) = harden_private_directory(&directory) {
            return Err(cleanup_after_open_failure(&handle, identity, reason));
        }
        let mut chain = Vec::with_capacity(parents.len() + 1);
        for (path, parent) in parent_paths.iter().zip(parents.iter()) {
            let parent_info = match handle_info(parent.as_raw_handle()) {
                Ok(info) => info,
                Err(reason) => {
                    return Err(cleanup_after_open_failure(&handle, identity, reason));
                }
            };
            let parent_clone = match parent.try_clone() {
                Ok(handle) => handle,
                Err(error) => {
                    return Err(cleanup_after_open_failure(
                        &handle,
                        identity,
                        StagingError::Io(error),
                    ));
                }
            };
            chain.push(ChainEntry {
                path: path.clone(),
                handle: Some(parent_clone),
                identity: Identity::from_info(&parent_info),
            });
        }
        chain.push(ChainEntry {
            path: directory.clone(),
            handle: Some(handle),
            identity,
        });
        Ok(Location {
            file_path: PathBuf::new(),
            directory_path: directory,
            chain,
            file_identity: None,
        })
    }

    fn unconfirmed_cleanup() -> CleanupError {
        CleanupError::Io(io::Error::other("无法确认新建暂存目录身份，未执行清理"))
    }

    fn cleanup_created_directory(handle: &OwnedHandle, identity: Identity) -> CleanupResult {
        let info = handle_info(handle.as_raw_handle()).map_err(cleanup_error)?;
        if is_reparse(&info) || !is_directory(&info) {
            return Err(CleanupError::IdentityChanged);
        }
        if Identity::from_info(&info) != identity {
            return Err(CleanupError::IdentityChanged);
        }
        mark_delete(handle.as_raw_handle())
    }

    fn cleanup_after_open_failure(
        handle: &OwnedHandle,
        identity: Identity,
        reason: StagingError,
    ) -> CreateDirectoryError {
        match cleanup_created_directory(handle, identity) {
            Ok(()) => CreateDirectoryError::Staging(reason),
            Err(cleanup) => CreateDirectoryError::CleanupFailed { reason, cleanup },
        }
    }

    pub(super) fn create_file(path: &Path) -> Result<File, StagingError> {
        let mut options = std::fs::OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .access_mode(FILE_GENERIC_WRITE.0 | DELETE.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
        let file = match options.open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(StagingError::ExistingTarget);
            }
            Err(error) => return Err(StagingError::Io(error)),
        };
        Ok(file)
    }

    impl Location {
        pub(super) fn file_path(&self, file_name: &str) -> PathBuf {
            self.directory_path.join(file_name)
        }

        pub(super) fn prepare_file<P>(
            &mut self,
            path: PathBuf,
            file: &File,
            before_checks: P,
        ) -> Result<(), StagingError>
        where
            P: FnOnce() -> Result<(), StagingError>,
        {
            // 首次检查也可能失败。保留原始句柄和路径供清理时核对身份。
            self.file_path = path;
            before_checks()?;
            let info = handle_info(file.as_raw_handle())?;
            self.file_identity = Some(Identity::from_info(&info));
            if is_reparse(&info) || is_directory(&info) {
                return Err(StagingError::UnsafeDirectory);
            }
            if info.nNumberOfLinks != 1 {
                return Err(StagingError::HardLink);
            }
            Ok(())
        }

        pub(super) fn verify_file(&self, file: &File) -> Result<u64, StagingError> {
            self.verify_parent_chain()?;
            let current = open_file_for_inspection(&self.file_path).map_err(|error| {
                if error.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                    || error.code() == ERROR_PATH_NOT_FOUND.to_hresult()
                {
                    StagingError::IdentityChanged
                } else {
                    StagingError::Io(io::Error::other(format!(
                        "检查暂存文件路径失败：{}",
                        io_error(error)
                    )))
                }
            })?;
            let current_info = handle_info(current.as_raw_handle())?;
            if is_reparse(&current_info) || is_directory(&current_info) {
                return Err(StagingError::UnsafeDirectory);
            }
            if Some(Identity::from_info(&current_info)) != self.file_identity {
                return Err(StagingError::IdentityChanged);
            }
            if current_info.nNumberOfLinks != 1 {
                return Err(StagingError::HardLink);
            }
            let held_info = handle_info(file.as_raw_handle())?;
            if Some(Identity::from_info(&held_info)) != self.file_identity {
                return Err(StagingError::IdentityChanged);
            }
            if held_info.nNumberOfLinks != 1 {
                return Err(StagingError::HardLink);
            }
            Ok((u64::from(held_info.nFileSizeHigh) << 32) | u64::from(held_info.nFileSizeLow))
        }

        pub(super) fn cleanup(&mut self, file: &mut Option<File>) -> CleanupResult {
            self.verify_parent_chain().map_err(cleanup_error)?;
            if let Some(handle) = file.as_ref() {
                let current = open_file_for_inspection(&self.file_path).map_err(|error| {
                    if error.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                        || error.code() == ERROR_PATH_NOT_FOUND.to_hresult()
                    {
                        CleanupError::IdentityChanged
                    } else {
                        CleanupError::Io(io_error(error))
                    }
                })?;
                let current_info = handle_info(current.as_raw_handle()).map_err(cleanup_error)?;
                if is_reparse(&current_info) || is_directory(&current_info) {
                    return Err(CleanupError::IdentityChanged);
                }
                if current_info.nNumberOfLinks != 1 {
                    return Err(CleanupError::HardLink);
                }
                let held_info = handle_info(handle.as_raw_handle()).map_err(cleanup_error)?;
                let original = Identity::from_info(&held_info);
                if Identity::from_info(&current_info) != original
                    || self
                        .file_identity
                        .is_some_and(|recorded| recorded != original)
                {
                    return Err(CleanupError::IdentityChanged);
                }
                if held_info.nNumberOfLinks != 1 {
                    return Err(CleanupError::HardLink);
                }
                mark_delete(handle.as_raw_handle())?;
            }
            file.take();
            let directory = self.chain.last_mut().ok_or(CleanupError::IdentityChanged)?;
            let handle = directory
                .handle
                .as_ref()
                .ok_or(CleanupError::IdentityChanged)?;
            mark_delete(handle.as_raw_handle())?;
            self.chain.pop();
            Ok(())
        }

        fn verify_parent_chain(&self) -> Result<(), StagingError> {
            for (index, entry) in self.chain.iter().enumerate() {
                let current = open_directory(&entry.path, false, true).map_err(|error| {
                    if error.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                        || error.code() == ERROR_PATH_NOT_FOUND.to_hresult()
                    {
                        StagingError::IdentityChanged
                    } else {
                        StagingError::Io(io::Error::other(format!(
                            "重新检查暂存父链失败：{}",
                            io_error(error)
                        )))
                    }
                })?;
                let info = handle_info(current.as_raw_handle())?;
                if is_reparse(&info) {
                    return Err(if index + 1 == self.chain.len() {
                        StagingError::UnsafeDirectory
                    } else {
                        StagingError::UnsafeParent
                    });
                }
                if !is_directory(&info) {
                    return Err(StagingError::UnsafeDirectory);
                }
                if Identity::from_info(&info) != entry.identity {
                    return Err(StagingError::IdentityChanged);
                }
            }
            Ok(())
        }
    }

    fn cleanup_error(error: StagingError) -> CleanupError {
        match error {
            StagingError::UnsafeParent => CleanupError::UnsafeParent,
            StagingError::HardLink => CleanupError::HardLink,
            StagingError::IdentityChanged
            | StagingError::UnsafeDirectory
            | StagingError::ExistingTarget => CleanupError::IdentityChanged,
            StagingError::Io(error) => CleanupError::Io(error),
            other => CleanupError::Io(io::Error::other(other.to_string())),
        }
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn open_directory(
        path: &Path,
        delete_access: bool,
        share_delete: bool,
    ) -> windows::core::Result<OwnedHandle> {
        let wide = wide_path(path);
        let mut access = FILE_READ_ATTRIBUTES.0 | FILE_TRAVERSE.0 | SYNCHRONIZE.0;
        if delete_access {
            access |= DELETE.0;
        }
        let flags = FILE_FLAGS_AND_ATTRIBUTES(
            FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0,
        );
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                access,
                FILE_SHARE_MODE(
                    FILE_SHARE_READ.0
                        | FILE_SHARE_WRITE.0
                        | if share_delete { FILE_SHARE_DELETE.0 } else { 0 },
                ),
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
        }?;
        Ok(unsafe { OwnedHandle::from_raw_handle(handle.0 as RawHandle) })
    }

    fn open_file_for_inspection(path: &Path) -> windows::core::Result<OwnedHandle> {
        let wide = wide_path(path);
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0,
                FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0),
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OPEN_REPARSE_POINT.0),
                None,
            )
        }?;
        Ok(unsafe { OwnedHandle::from_raw_handle(handle.0 as RawHandle) })
    }

    pub(super) fn handle_info(
        handle: RawHandle,
    ) -> Result<BY_HANDLE_FILE_INFORMATION, StagingError> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(handle), &mut info) }
            .map_err(|error| StagingError::Io(io_error(error)))?;
        Ok(info)
    }

    pub(super) fn is_reparse(info: &BY_HANDLE_FILE_INFORMATION) -> bool {
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }

    pub(super) fn is_directory(info: &BY_HANDLE_FILE_INFORMATION) -> bool {
        info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    pub(super) fn mark_delete(handle: RawHandle) -> Result<(), CleanupError> {
        let flags = FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        );
        let info = FILE_DISPOSITION_INFO_EX { Flags: flags };
        unsafe {
            SetFileInformationByHandle(
                HANDLE(handle),
                FileDispositionInfoEx,
                &info as *const _ as *const c_void,
                size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        }
        .map_err(|error| {
            CleanupError::Io(io::Error::other(format!(
                "标记暂存对象删除失败：{}",
                io_error(error)
            )))
        })
    }

    pub(super) fn harden_private_directory(path: &Path) -> Result<(), StagingError> {
        let wide = wide_path(path);
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(|error| {
                StagingError::Io(io::Error::other(format!(
                    "读取当前用户令牌失败：{}",
                    io_error(error)
                )))
            })?;
            let token = OwnedHandle::from_raw_handle(token.0 as RawHandle);
            let mut size = 0u32;
            let _ =
                GetTokenInformation(HANDLE(token.as_raw_handle()), TokenUser, None, 0, &mut size);
            if size == 0 {
                return Err(StagingError::Io(io::Error::other("当前用户令牌大小不可用")));
            }
            let mut token_buffer = vec![0u8; size as usize];
            GetTokenInformation(
                HANDLE(token.as_raw_handle()),
                TokenUser,
                Some(token_buffer.as_mut_ptr() as *mut c_void),
                size,
                &mut size,
            )
            .map_err(|error| {
                StagingError::Io(io::Error::other(format!(
                    "读取当前用户令牌信息失败：{}",
                    io_error(error)
                )))
            })?;
            let sid: PSID = (*token_buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let mut acl_buffer = vec![0u8; 1024];
            let acl = acl_buffer.as_mut_ptr().cast::<ACL>();
            InitializeAcl(acl, acl_buffer.len() as u32, ACL_REVISION).map_err(|error| {
                StagingError::Io(io::Error::other(format!(
                    "初始化 ACL 失败：{}",
                    io_error(error)
                )))
            })?;
            AddAccessAllowedAce(acl, ACL_REVISION, FILE_ALL_ACCESS.0, sid).map_err(|error| {
                StagingError::Io(io::Error::other(format!(
                    "添加 ACL 项失败：{}",
                    io_error(error)
                )))
            })?;
            let result = SetNamedSecurityInfoW(
                PCWSTR(wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            );
            if result != ERROR_SUCCESS {
                return Err(StagingError::Io(io::Error::other(format!(
                    "设置私有目录 ACL 失败：{}",
                    io::Error::from_raw_os_error(result.0 as i32)
                ))));
            }
        }
        Ok(())
    }

    fn io_error(error: windows::core::Error) -> io::Error {
        io::Error::from_raw_os_error(error.code().0)
    }
}

#[cfg(not(windows))]
mod platform {
    use std::fs::{self, File, OpenOptions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::path::{Component, Path, PathBuf};

    use super::{CleanupError, CleanupResult, StagingError};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Identity {
        device: u64,
        inode: u64,
    }

    impl Identity {
        fn from_metadata(metadata: &fs::Metadata) -> Self {
            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            }
        }
    }

    struct ChainEntry {
        path: PathBuf,
        handle: Option<File>,
        identity: Identity,
    }

    pub(super) struct Location {
        pub(super) file_path: PathBuf,
        pub(super) directory_path: PathBuf,
        chain: Vec<ChainEntry>,
        file_identity: Option<Identity>,
    }

    pub(super) enum CreateDirectoryError {
        Collision,
        Staging(StagingError),
        CleanupFailed {
            reason: StagingError,
            cleanup: CleanupError,
        },
    }

    pub(super) fn parent_chain_paths(parent: &Path) -> Result<Vec<PathBuf>, StagingError> {
        if !parent.is_absolute() {
            return Err(StagingError::InvalidParent);
        }
        let mut current = PathBuf::new();
        let mut paths = Vec::new();
        for component in parent.components() {
            match component {
                Component::RootDir => {
                    current.push(component.as_os_str());
                    paths.push(current.clone());
                }
                Component::Normal(name) => {
                    current.push(name);
                    paths.push(current.clone());
                }
                Component::CurDir | Component::ParentDir => {
                    return Err(StagingError::InvalidParent);
                }
                Component::Prefix(_) => {
                    return Err(StagingError::InvalidParent);
                }
            }
        }
        if paths.is_empty() {
            return Err(StagingError::InvalidParent);
        }
        for path in &paths {
            let metadata = fs::symlink_metadata(path).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    StagingError::ParentUnavailable
                } else {
                    StagingError::Io(error)
                }
            })?;
            if metadata.file_type().is_symlink() {
                return Err(StagingError::UnsafeParent);
            }
            if !metadata.is_dir() {
                return Err(StagingError::InvalidParent);
            }
        }
        Ok(paths)
    }

    pub(super) fn open_parent_chain(paths: &[PathBuf]) -> Result<Vec<File>, StagingError> {
        let mut handles = Vec::with_capacity(paths.len());
        for path in paths {
            let metadata = fs::symlink_metadata(path).map_err(|error| StagingError::Io(error))?;
            if metadata.file_type().is_symlink() {
                return Err(StagingError::UnsafeParent);
            }
            if !metadata.is_dir() {
                return Err(StagingError::InvalidParent);
            }
            handles.push(File::open(path).map_err(StagingError::Io)?);
        }
        Ok(handles)
    }

    pub(super) fn create_directory<D, O>(
        parent_paths: &[PathBuf],
        parents: &[File],
        directory: PathBuf,
        after_create_directory: &mut D,
        after_open_directory: &mut O,
    ) -> Result<Location, CreateDirectoryError>
    where
        D: FnMut(&Path) -> Result<(), StagingError>,
        O: FnMut(&Path) -> Result<(), StagingError>,
    {
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(CreateDirectoryError::Collision);
            }
            Err(error) => {
                return Err(CreateDirectoryError::Staging(StagingError::Io(error)));
            }
        }
        // mkdir 不返回句柄。立即持有目录并以它为准，不能从稍后重查的路径认领替身。
        let unconfirmed = |error| CreateDirectoryError::CleanupFailed {
            reason: StagingError::Io(error),
            cleanup: unconfirmed_cleanup(),
        };
        let handle = File::open(directory.join(".")).map_err(unconfirmed)?;
        let held = handle.metadata().map_err(unconfirmed)?;
        if !held.is_dir() {
            return Err(CreateDirectoryError::CleanupFailed {
                reason: StagingError::UnsafeDirectory,
                cleanup: unconfirmed_cleanup(),
            });
        }
        let identity = Identity::from_metadata(&held);
        if let Err(reason) = after_create_directory(&directory) {
            return Err(CreateDirectoryError::CleanupFailed {
                reason,
                cleanup: unconfirmed_cleanup(),
            });
        }
        let metadata = match fs::symlink_metadata(&directory) {
            Ok(metadata) => metadata,
            Err(error) => {
                return Err(CreateDirectoryError::CleanupFailed {
                    reason: StagingError::Io(error),
                    cleanup: unconfirmed_cleanup(),
                });
            }
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(CreateDirectoryError::CleanupFailed {
                reason: StagingError::UnsafeDirectory,
                cleanup: CleanupError::IdentityChanged,
            });
        }
        if Identity::from_metadata(&metadata) != identity {
            return Err(CreateDirectoryError::CleanupFailed {
                reason: StagingError::IdentityChanged,
                cleanup: CleanupError::IdentityChanged,
            });
        }
        if let Err(reason) = after_open_directory(&directory) {
            return Err(cleanup_after_open_failure(&directory, identity, reason));
        }
        let mut chain = Vec::with_capacity(parents.len() + 1);
        for (path, handle) in parent_paths.iter().zip(parents.iter()) {
            let metadata = match handle.metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    return Err(cleanup_after_open_failure(
                        &directory,
                        identity,
                        StagingError::Io(error),
                    ));
                }
            };
            let cloned = match handle.try_clone() {
                Ok(handle) => handle,
                Err(error) => {
                    return Err(cleanup_after_open_failure(
                        &directory,
                        identity,
                        StagingError::Io(error),
                    ));
                }
            };
            chain.push(ChainEntry {
                path: path.clone(),
                handle: Some(cloned),
                identity: Identity::from_metadata(&metadata),
            });
        }
        chain.push(ChainEntry {
            path: directory.clone(),
            handle: Some(handle),
            identity,
        });
        Ok(Location {
            file_path: PathBuf::new(),
            directory_path: directory,
            chain,
            file_identity: None,
        })
    }

    fn unconfirmed_cleanup() -> CleanupError {
        CleanupError::Io(io::Error::other("无法确认新建暂存目录身份，未执行清理"))
    }

    fn cleanup_metadata_error(error: io::Error) -> CleanupError {
        if error.kind() == io::ErrorKind::NotFound {
            CleanupError::IdentityChanged
        } else {
            CleanupError::Io(error)
        }
    }

    fn cleanup_created_directory(directory: &Path, identity: Identity) -> CleanupResult {
        let metadata = fs::symlink_metadata(directory).map_err(cleanup_metadata_error)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(CleanupError::IdentityChanged);
        }
        if Identity::from_metadata(&metadata) != identity {
            return Err(CleanupError::IdentityChanged);
        }
        fs::remove_dir(directory).map_err(CleanupError::Io)
    }

    fn cleanup_after_open_failure(
        directory: &Path,
        identity: Identity,
        reason: StagingError,
    ) -> CreateDirectoryError {
        match cleanup_created_directory(directory, identity) {
            Ok(()) => CreateDirectoryError::Staging(reason),
            Err(cleanup) => CreateDirectoryError::CleanupFailed { reason, cleanup },
        }
    }

    pub(super) fn create_file(path: &Path) -> Result<File, StagingError> {
        let mut options = OpenOptions::new();
        // 只允许创建时取得的描述符写入，普通用户后续打开文件只能读取。
        options.write(true).create_new(true).mode(0o400);
        #[cfg(target_os = "linux")]
        options.custom_flags(0x2_0000);
        let file = match options.open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(StagingError::ExistingTarget);
            }
            Err(error) => return Err(StagingError::Io(error)),
        };
        Ok(file)
    }

    impl Location {
        pub(super) fn file_path(&self, file_name: &str) -> PathBuf {
            self.directory_path.join(file_name)
        }

        #[cfg(target_os = "linux")]
        fn held_directory(&self) -> Result<&File, StagingError> {
            self.chain
                .last()
                .and_then(|entry| entry.handle.as_ref())
                .ok_or(StagingError::IdentityChanged)
        }

        #[cfg(target_os = "linux")]
        fn verify_held_directory(&self) -> Result<(), StagingError> {
            let entry = self.chain.last().ok_or(StagingError::IdentityChanged)?;
            let directory = entry.handle.as_ref().ok_or(StagingError::IdentityChanged)?;
            let metadata = directory.metadata().map_err(StagingError::Io)?;
            if !metadata.is_dir() {
                return Err(StagingError::UnsafeDirectory);
            }
            if Identity::from_metadata(&metadata) != entry.identity {
                return Err(StagingError::IdentityChanged);
            }
            Ok(())
        }

        #[cfg(target_os = "linux")]
        pub(super) fn creation_path(&self, file_name: &str) -> Result<PathBuf, StagingError> {
            use std::os::unix::io::AsRawFd;

            validate_leaf_name(file_name)?;
            self.verify_held_directory()?;
            let directory = self.held_directory()?;
            Ok(PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(file_name))
        }

        #[cfg(target_os = "linux")]
        pub(super) fn verify_created_file(
            &self,
            path: &Path,
            file: &File,
        ) -> Result<(), StagingError> {
            self.verify_parent_chain()?;
            self.verify_held_directory()?;
            let metadata = fs::symlink_metadata(path).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    StagingError::IdentityChanged
                } else {
                    StagingError::Io(error)
                }
            })?;
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(StagingError::UnsafeDirectory);
            }
            let held = file.metadata().map_err(StagingError::Io)?;
            if !held.is_file() {
                return Err(StagingError::UnsafeDirectory);
            }
            if Identity::from_metadata(&metadata) != Identity::from_metadata(&held) {
                return Err(StagingError::IdentityChanged);
            }
            if metadata.nlink() != 1 || held.nlink() != 1 {
                return Err(StagingError::HardLink);
            }
            Ok(())
        }

        pub(super) fn prepare_file<P>(
            &mut self,
            path: PathBuf,
            file: &File,
            before_checks: P,
        ) -> Result<(), StagingError>
        where
            P: FnOnce() -> Result<(), StagingError>,
        {
            // 首次检查也可能失败。保留原始句柄和路径供清理时核对身份。
            self.file_path = path;
            before_checks()?;
            let metadata = file.metadata().map_err(StagingError::Io)?;
            self.file_identity = Some(Identity::from_metadata(&metadata));
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(StagingError::UnsafeDirectory);
            }
            if metadata.nlink() != 1 {
                return Err(StagingError::HardLink);
            }
            Ok(())
        }

        pub(super) fn verify_file(&self, file: &File) -> Result<u64, StagingError> {
            self.verify_parent_chain()?;
            #[cfg(target_os = "linux")]
            self.verify_held_directory()?;
            let metadata = fs::symlink_metadata(&self.file_path).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    StagingError::IdentityChanged
                } else {
                    StagingError::Io(error)
                }
            })?;
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(StagingError::UnsafeDirectory);
            }
            if Some(Identity::from_metadata(&metadata)) != self.file_identity {
                return Err(StagingError::IdentityChanged);
            }
            if metadata.nlink() != 1 {
                return Err(StagingError::HardLink);
            }
            let held = file.metadata().map_err(StagingError::Io)?;
            if Some(Identity::from_metadata(&held)) != self.file_identity {
                return Err(StagingError::IdentityChanged);
            }
            if held.nlink() != 1 {
                return Err(StagingError::HardLink);
            }
            Ok(held.len())
        }

        pub(super) fn cleanup(&mut self, file: &mut Option<File>) -> CleanupResult {
            self.verify_parent_chain().map_err(cleanup_error)?;
            #[cfg(target_os = "linux")]
            self.verify_held_directory().map_err(cleanup_error)?;
            if let Some(handle) = file.as_ref() {
                let metadata =
                    fs::symlink_metadata(&self.file_path).map_err(cleanup_metadata_error)?;
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Err(CleanupError::IdentityChanged);
                }
                let held = handle.metadata().map_err(CleanupError::Io)?;
                let original = Identity::from_metadata(&held);
                if Identity::from_metadata(&metadata) != original
                    || self
                        .file_identity
                        .is_some_and(|recorded| recorded != original)
                {
                    return Err(CleanupError::IdentityChanged);
                }
                if metadata.nlink() != 1 || held.nlink() != 1 {
                    return Err(CleanupError::HardLink);
                }
                fs::remove_file(&self.file_path).map_err(CleanupError::Io)?;
            }
            file.take();
            fs::remove_dir(&self.directory_path).map_err(CleanupError::Io)?;
            self.chain.pop();
            Ok(())
        }

        pub(super) fn verify_parent_chain(&self) -> Result<(), StagingError> {
            for (index, entry) in self.chain.iter().enumerate() {
                let metadata = fs::symlink_metadata(&entry.path).map_err(|error| {
                    if error.kind() == io::ErrorKind::NotFound {
                        StagingError::IdentityChanged
                    } else {
                        StagingError::Io(error)
                    }
                })?;
                if metadata.file_type().is_symlink() {
                    return Err(if index + 1 == self.chain.len() {
                        StagingError::UnsafeDirectory
                    } else {
                        StagingError::UnsafeParent
                    });
                }
                if !metadata.is_dir() {
                    return Err(StagingError::UnsafeDirectory);
                }
                if Identity::from_metadata(&metadata) != entry.identity {
                    return Err(StagingError::IdentityChanged);
                }
            }
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    fn validate_leaf_name(file_name: &str) -> Result<(), StagingError> {
        if file_name.is_empty()
            || file_name == "."
            || file_name == ".."
            || file_name
                .chars()
                .any(|character| matches!(character, '/' | '\\' | '\0'))
        {
            return Err(StagingError::UnsafeDirectory);
        }
        let mut components = Path::new(file_name).components();
        if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
            return Err(StagingError::UnsafeDirectory);
        }
        Ok(())
    }

    fn cleanup_error(error: StagingError) -> CleanupError {
        match error {
            StagingError::UnsafeParent => CleanupError::UnsafeParent,
            StagingError::HardLink => CleanupError::HardLink,
            StagingError::IdentityChanged
            | StagingError::UnsafeDirectory
            | StagingError::ExistingTarget => CleanupError::IdentityChanged,
            StagingError::Io(error) => CleanupError::Io(error),
            other => CleanupError::Io(io::Error::other(other.to_string())),
        }
    }
}
