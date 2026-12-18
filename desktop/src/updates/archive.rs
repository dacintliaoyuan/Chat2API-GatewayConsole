//! 便携 ZIP 附件的校验与有界解压。

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use zip::{CompressionMethod, ZipArchive, ZipReadOptions};

pub const PORTABLE_DIRECTORY: &str = "UM2API";
pub const PORTABLE_DESKTOP_PROGRAM: &str = "UM2API/UM2API.exe";
pub const PORTABLE_GATEWAY_PROGRAM: &str = "UM2API/um-gateway.exe";
pub const PORTABLE_THIRD_PARTY: &str = "UM2API/ThirdParty.zip";
pub const PORTABLE_README: &str = "UM2API/Readme.txt";
pub const PORTABLE_MARKER: &str = "UM2API/portable.flag";
pub const PORTABLE_ENTRY_NAMES: [&str; 5] = [
    PORTABLE_DESKTOP_PROGRAM,
    PORTABLE_GATEWAY_PROGRAM,
    PORTABLE_THIRD_PARTY,
    PORTABLE_README,
    PORTABLE_MARKER,
];
pub const MAX_PORTABLE_ARCHIVE_BYTES: u64 = 536_870_912;
pub const MAX_PORTABLE_EXTRACTED_BYTES: u64 = 536_870_912;

const COPY_BUFFER_BYTES: usize = 8 * 1024;
const PROGRAM_HEADER_BYTES: usize = 65_536;

#[derive(Debug)]
pub enum PortableArchiveError {
    ArchiveTooLarge {
        actual: u64,
        max: u64,
    },
    InvalidArchive(String),
    DuplicateEntry,
    CaseAlias(String),
    CaseVariant(String),
    UnexpectedEntry(String),
    UnsafeName(String),
    MissingEntry(String),
    EntryTypeRejected(String),
    EncryptedEntry(String),
    UnsupportedCompression {
        name: String,
        method: String,
    },
    EntryTooLarge {
        name: String,
        size: u64,
        max: u64,
    },
    ExtractedTooLarge {
        actual: u64,
        max: u64,
    },
    EmptyEntry(String),
    NonEmptyMarker(String),
    InvalidProgram(String),
    ChecksumMismatch(String),
    TruncatedEntry(String),
    ExistingTarget(String),
    ReparsePoint(String),
    InvalidDestination(String),
    Cancelled,
    CleanupFailed {
        cause: Box<PortableArchiveError>,
        reason: String,
    },
    Io(io::Error),
}

impl fmt::Display for PortableArchiveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ArchiveTooLarge { actual, max } => {
                write!(formatter, "便携包过大：{actual} 字节，上限 {max} 字节")
            }
            Self::InvalidArchive(reason) => write!(formatter, "便携包无效：{reason}"),
            Self::DuplicateEntry => formatter.write_str("便携包存在重复条目"),
            Self::CaseAlias(name) => write!(formatter, "便携包存在大小写别名：{name}"),
            Self::CaseVariant(name) => write!(formatter, "便携包条目大小写不符：{name}"),
            Self::UnexpectedEntry(name) => write!(formatter, "便携包包含多余条目：{name}"),
            Self::UnsafeName(name) => write!(formatter, "便携包条目名不安全：{name}"),
            Self::MissingEntry(name) => write!(formatter, "便携包缺少条目：{name}"),
            Self::EntryTypeRejected(name) => write!(formatter, "便携包条目类型不符：{name}"),
            Self::EncryptedEntry(name) => write!(formatter, "便携包条目已加密：{name}"),
            Self::UnsupportedCompression { name, method } => {
                write!(formatter, "便携包条目压缩方法不受支持：{name}（{method}）")
            }
            Self::EntryTooLarge { name, size, max } => {
                write!(
                    formatter,
                    "便携包条目过大：{name} {size} 字节，上限 {max} 字节"
                )
            }
            Self::ExtractedTooLarge { actual, max } => {
                write!(
                    formatter,
                    "便携包解压总量过大：{actual} 字节，上限 {max} 字节"
                )
            }
            Self::EmptyEntry(name) => write!(formatter, "便携包关键文件为空：{name}"),
            Self::NonEmptyMarker(name) => write!(formatter, "便携包标记文件必须为空：{name}"),
            Self::InvalidProgram(name) => write!(formatter, "便携包程序文件类型不符：{name}"),
            Self::ChecksumMismatch(name) => write!(formatter, "便携包条目 CRC 校验失败：{name}"),
            Self::TruncatedEntry(name) => write!(formatter, "便携包条目被截断：{name}"),
            Self::ExistingTarget(name) => write!(formatter, "便携包目标已存在：{name}"),
            Self::ReparsePoint(name) => write!(formatter, "便携包目标为重解析点：{name}"),
            Self::InvalidDestination(reason) => {
                write!(formatter, "便携包目标目录无效：{reason}")
            }
            Self::Cancelled => formatter.write_str("便携包解压已取消"),
            Self::CleanupFailed { cause, reason } => {
                write!(formatter, "便携包清理失败（原错误：{cause}）：{reason}")
            }
            Self::Io(error) => write!(formatter, "便携包读写失败：{error}"),
        }
    }
}

impl std::error::Error for PortableArchiveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::CleanupFailed { cause, .. } => Some(cause.as_ref()),
            _ => None,
        }
    }
}

impl From<io::Error> for PortableArchiveError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn extract_portable_archive<C>(
    source: &[u8],
    destination: &Path,
    is_cancelled: C,
) -> Result<PathBuf, PortableArchiveError>
where
    C: FnMut() -> bool,
{
    let expected_len = source.len() as u64;
    extract_portable_archive_reader(Cursor::new(source), expected_len, destination, is_cancelled)
}

pub fn extract_portable_archive_from_file<C>(
    source: &File,
    destination: &Path,
    is_cancelled: C,
) -> Result<PathBuf, PortableArchiveError>
where
    C: FnMut() -> bool,
{
    let metadata = source.metadata()?;
    if !metadata.is_file() {
        return Err(PortableArchiveError::InvalidArchive(
            "来源不是普通文件".to_owned(),
        ));
    }
    let expected_len = metadata.len();
    extract_portable_archive_reader(source, expected_len, destination, is_cancelled)
}

pub fn extract_portable_archive_reader<R, C>(
    source: R,
    expected_len: u64,
    destination: &Path,
    is_cancelled: C,
) -> Result<PathBuf, PortableArchiveError>
where
    R: Read + Seek,
    C: FnMut() -> bool,
{
    extract_portable_archive_reader_with_hooks(
        source,
        expected_len,
        destination,
        is_cancelled,
        |_| Ok(()),
        |_| Ok(()),
        |_| {},
    )
}

#[cfg(test)]
pub(crate) fn extract_portable_archive_with_root_hooks<C, F, G>(
    source: &[u8],
    destination: &Path,
    is_cancelled: C,
    after_root_created: F,
    after_root_opened: G,
) -> Result<PathBuf, PortableArchiveError>
where
    C: FnMut() -> bool,
    F: FnOnce(&Path) -> Result<(), PortableArchiveError>,
    G: FnOnce(&Path) -> Result<(), PortableArchiveError>,
{
    let expected_len = source.len() as u64;
    extract_portable_archive_reader_with_hooks(
        Cursor::new(source),
        expected_len,
        destination,
        is_cancelled,
        after_root_created,
        after_root_opened,
        |_| {},
    )
}

#[cfg(test)]
pub(crate) fn extract_portable_archive_with_cleanup_hook<C, H>(
    source: &[u8],
    destination: &Path,
    is_cancelled: C,
    cleanup_observer: H,
) -> Result<PathBuf, PortableArchiveError>
where
    C: FnMut() -> bool,
    H: FnMut(&Path),
{
    let expected_len = source.len() as u64;
    extract_portable_archive_reader_with_hooks(
        Cursor::new(source),
        expected_len,
        destination,
        is_cancelled,
        |_| Ok(()),
        |_| Ok(()),
        cleanup_observer,
    )
}

fn extract_portable_archive_reader_with_hooks<R, C, F, G, H>(
    mut source: R,
    expected_len: u64,
    destination: &Path,
    mut is_cancelled: C,
    after_root_created: F,
    after_root_opened: G,
    mut cleanup_observer: H,
) -> Result<PathBuf, PortableArchiveError>
where
    R: Read + Seek,
    C: FnMut() -> bool,
    F: FnOnce(&Path) -> Result<(), PortableArchiveError>,
    G: FnOnce(&Path) -> Result<(), PortableArchiveError>,
    H: FnMut(&Path),
{
    if expected_len > MAX_PORTABLE_ARCHIVE_BYTES {
        return Err(PortableArchiveError::ArchiveTooLarge {
            actual: expected_len,
            max: MAX_PORTABLE_ARCHIVE_BYTES,
        });
    }
    if is_cancelled() {
        return Err(PortableArchiveError::Cancelled);
    }
    let actual_len = source.seek(SeekFrom::End(0))?;
    if actual_len > MAX_PORTABLE_ARCHIVE_BYTES {
        return Err(PortableArchiveError::ArchiveTooLarge {
            actual: actual_len,
            max: MAX_PORTABLE_ARCHIVE_BYTES,
        });
    }
    if actual_len != expected_len {
        return Err(PortableArchiveError::InvalidArchive(
            "归档长度与已复核长度不一致".to_owned(),
        ));
    }
    source.seek(SeekFrom::Start(0))?;
    let destination_snapshot = validate_destination(destination)?;
    let mut archive = ZipArchive::new(source)
        .map_err(|error| PortableArchiveError::InvalidArchive(error.to_string()))?;
    let names = validate_names(&archive)?;
    archive
        .validate_header_consistency()
        .map_err(|error| PortableArchiveError::InvalidArchive(error.to_string()))?;
    let plans = validate_entries(&archive, &names)?;
    let root = destination.join(PORTABLE_DIRECTORY);
    if is_cancelled() {
        return Err(PortableArchiveError::Cancelled);
    }
    let destination_guards = DirectoryGuards::acquire(&destination_snapshot)?;
    verify_directories(&destination_snapshot).map_err(PortableArchiveError::InvalidDestination)?;
    destination_guards
        .verify(&destination_snapshot)
        .map_err(PortableArchiveError::InvalidDestination)?;
    check_new_root(&root)?;
    let (root_guard, root_snapshot) = DirectoryGuard::create_new(&root)?;
    if let Err(error) = after_root_created(&root) {
        drop(root_guard);
        return Err(created_root_failure(
            &root,
            &destination_snapshot,
            Some(&root_snapshot),
            error,
            &mut cleanup_observer,
        ));
    }
    if let Err(reason) = verify_directory(&root_snapshot) {
        drop(root_guard);
        return Err(created_root_failure(
            &root,
            &destination_snapshot,
            Some(&root_snapshot),
            PortableArchiveError::InvalidDestination(reason),
            &mut cleanup_observer,
        ));
    }
    if let Err(reason) = root_guard.verify(&root_snapshot) {
        drop(root_guard);
        return Err(created_root_failure(
            &root,
            &destination_snapshot,
            Some(&root_snapshot),
            PortableArchiveError::InvalidDestination(reason),
            &mut cleanup_observer,
        ));
    }
    // Unix 保留首次打开的句柄，直到解压结束，避免目录删除后 inode 被复用。
    #[cfg(windows)]
    drop(root_guard);
    if let Err(error) = after_root_opened(&root) {
        return Err(created_root_failure(
            &root,
            &destination_snapshot,
            Some(&root_snapshot),
            error,
            &mut cleanup_observer,
        ));
    }
    drop(destination_guards);
    let mut created_files = Vec::new();
    let result = extract_entries(
        &mut archive,
        &plans,
        &root,
        &root_snapshot,
        &destination_snapshot,
        &mut created_files,
        &mut is_cancelled,
    )
    .and_then(|()| {
        verify_extracted_files(
            &mut archive,
            &created_files,
            &root_snapshot,
            &destination_snapshot,
            &mut is_cancelled,
        )
    });
    match result {
        Ok(()) => Ok(root),
        Err(error) => match cleanup(
            &created_files,
            &root,
            &root_snapshot,
            &destination_snapshot,
            &mut cleanup_observer,
        ) {
            Ok(()) => Err(error),
            Err(reason) => Err(PortableArchiveError::CleanupFailed {
                cause: Box::new(error),
                reason,
            }),
        },
    }
}

fn extract_entries<C>(
    archive: &mut ZipArchive<impl Read + Seek>,
    plans: &[EntryPlan],
    root: &Path,
    root_snapshot: &DirectorySnapshot,
    destination_snapshot: &[DirectorySnapshot],
    created_files: &mut Vec<CreatedFile>,
    is_cancelled: &mut C,
) -> Result<(), PortableArchiveError>
where
    C: FnMut() -> bool,
{
    let mut buffer = [0u8; COPY_BUFFER_BYTES];
    for plan in plans {
        if is_cancelled() {
            return Err(PortableArchiveError::Cancelled);
        }
        let destination_guards = DirectoryGuards::acquire(destination_snapshot)?;
        let root_guard = DirectoryGuard::open(root_snapshot)?;
        verify_directories(destination_snapshot)
            .map_err(PortableArchiveError::InvalidDestination)?;
        destination_guards
            .verify(destination_snapshot)
            .map_err(PortableArchiveError::InvalidDestination)?;
        if let Err(reason) = verify_directory(root_snapshot) {
            return Err(PortableArchiveError::InvalidDestination(reason));
        }
        root_guard
            .verify(root_snapshot)
            .map_err(PortableArchiveError::InvalidDestination)?;
        let mut entry = archive
            .by_index_with_options(
                plan.index,
                ZipReadOptions::new().enforce_header_consistency(true),
            )
            .map_err(|error| PortableArchiveError::InvalidArchive(error.to_string()))?;
        let name = &plan.name[PORTABLE_DIRECTORY.len() + 1..];
        let path = root.join(name);
        #[cfg(target_os = "linux")]
        let mut target = root_guard.open_new_child(name)?;
        #[cfg(not(target_os = "linux"))]
        let mut target = match open_new_output_file(&path) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(PortableArchiveError::ExistingTarget(name.to_owned()));
            }
            Err(error) => return Err(PortableArchiveError::Io(error)),
        };
        let created_index = created_files.len();
        created_files.push(CreatedFile {
            name: plan.name,
            path: path.clone(),
            identity: None,
            index: plan.index,
            size: plan.size,
        });
        let identity = handle_identity(&target)
            .ok_or_else(|| PortableArchiveError::Io(io::Error::other("无法确认已创建文件身份")))?;
        created_files[created_index].identity = Some(identity);
        #[cfg(target_os = "linux")]
        root_guard.verify_created_file(root_snapshot, &path, &target, name, identity)?;
        let mut written = 0u64;
        let mut header = Vec::new();
        loop {
            if is_cancelled() {
                return Err(PortableArchiveError::Cancelled);
            }
            let read = match entry.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) => return Err(map_read_error(plan.name, error)),
            };
            written += read as u64;
            if written > plan.size {
                return Err(PortableArchiveError::EntryTooLarge {
                    name: plan.name.to_owned(),
                    size: written,
                    max: plan.size,
                });
            }
            if header.len() < PROGRAM_HEADER_BYTES && is_program(plan.name) {
                let take = (PROGRAM_HEADER_BYTES - header.len()).min(read);
                header.extend_from_slice(&buffer[..take]);
            }
            target.write_all(&buffer[..read])?;
        }
        if written != plan.size {
            return Err(PortableArchiveError::TruncatedEntry(plan.name.to_owned()));
        }
        target.flush()?;
        drop(target);
        drop(root_guard);
        drop(destination_guards);
        if is_cancelled() {
            return Err(PortableArchiveError::Cancelled);
        }
        if plan.name == PORTABLE_MARKER && written != 0 {
            return Err(PortableArchiveError::NonEmptyMarker(plan.name.to_owned()));
        }
        if is_program(plan.name) && !check_program(&header, plan.name == PORTABLE_DESKTOP_PROGRAM) {
            return Err(PortableArchiveError::InvalidProgram(plan.name.to_owned()));
        }
        if plan.name == PORTABLE_THIRD_PARTY {
            let destination_guards = DirectoryGuards::acquire(destination_snapshot)?;
            let root_guard = DirectoryGuard::open(root_snapshot)?;
            verify_directories(destination_snapshot)
                .map_err(PortableArchiveError::InvalidDestination)?;
            destination_guards
                .verify(destination_snapshot)
                .map_err(PortableArchiveError::InvalidDestination)?;
            if let Err(reason) = verify_directory(root_snapshot) {
                return Err(PortableArchiveError::InvalidDestination(reason));
            }
            root_guard
                .verify(root_snapshot)
                .map_err(PortableArchiveError::InvalidDestination)?;
            let nested = File::open(&path).map_err(PortableArchiveError::Io)?;
            let nested = ZipArchive::new(nested).map_err(|_| {
                PortableArchiveError::InvalidArchive(format!("{name} 不是有效 ZIP 归档"))
            })?;
            if nested.index_for_name("manifest.json").is_none() {
                return Err(PortableArchiveError::InvalidArchive(format!(
                    "{name} 缺少 manifest.json"
                )));
            }
        }
    }
    Ok(())
}

fn open_new_output_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
        options.share_mode(FILE_SHARE_READ.0);
    }
    options.open(path)
}

fn verify_extracted_files<R, C>(
    archive: &mut ZipArchive<R>,
    created_files: &[CreatedFile],
    root_snapshot: &DirectorySnapshot,
    destination_snapshot: &[DirectorySnapshot],
    is_cancelled: &mut C,
) -> Result<(), PortableArchiveError>
where
    R: Read + Seek,
    C: FnMut() -> bool,
{
    if is_cancelled() {
        return Err(PortableArchiveError::Cancelled);
    }
    let destination_guards = DirectoryGuards::acquire(destination_snapshot)?;
    let root_guard = DirectoryGuard::open(root_snapshot)?;
    verify_directories(destination_snapshot).map_err(PortableArchiveError::InvalidDestination)?;
    destination_guards
        .verify(destination_snapshot)
        .map_err(PortableArchiveError::InvalidDestination)?;
    verify_directory(root_snapshot).map_err(PortableArchiveError::InvalidDestination)?;
    root_guard
        .verify(root_snapshot)
        .map_err(PortableArchiveError::InvalidDestination)?;

    for created in created_files {
        if is_cancelled() {
            return Err(PortableArchiveError::Cancelled);
        }
        verify_created_file(archive, created, is_cancelled)?;
    }

    if is_cancelled() {
        return Err(PortableArchiveError::Cancelled);
    }
    verify_directories(destination_snapshot).map_err(PortableArchiveError::InvalidDestination)?;
    destination_guards
        .verify(destination_snapshot)
        .map_err(PortableArchiveError::InvalidDestination)?;
    verify_directory(root_snapshot).map_err(PortableArchiveError::InvalidDestination)?;
    root_guard
        .verify(root_snapshot)
        .map_err(PortableArchiveError::InvalidDestination)?;
    if is_cancelled() {
        return Err(PortableArchiveError::Cancelled);
    }
    Ok(())
}

fn verify_created_file<R, C>(
    archive: &mut ZipArchive<R>,
    created: &CreatedFile,
    is_cancelled: &mut C,
) -> Result<(), PortableArchiveError>
where
    R: Read + Seek,
    C: FnMut() -> bool,
{
    if is_cancelled() {
        return Err(PortableArchiveError::Cancelled);
    }
    let expected_identity = created.identity.ok_or_else(|| {
        PortableArchiveError::Io(io::Error::other(format!(
            "无法确认已写出文件身份：{}",
            created.name
        )))
    })?;
    verify_path_file(&created.path, created.name, expected_identity)?;
    let mut file = open_existing_file_for_verification(&created.path)?;
    verify_open_file(&file, created.name, expected_identity, created.size)?;
    let mut entry = archive
        .by_index_with_options(
            created.index,
            ZipReadOptions::new().enforce_header_consistency(true),
        )
        .map_err(|error| PortableArchiveError::InvalidArchive(error.to_string()))?;
    compare_file_with_entry(&mut file, &mut entry, created, is_cancelled)?;
    verify_path_file(&created.path, created.name, expected_identity)?;
    verify_open_file(&file, created.name, expected_identity, created.size)?;
    if is_cancelled() {
        return Err(PortableArchiveError::Cancelled);
    }
    Ok(())
}

fn verify_path_file(
    path: &Path,
    name: &str,
    expected_identity: FileIdentity,
) -> Result<(), PortableArchiveError> {
    let raw = fs::symlink_metadata(path)?;
    if raw.file_type().is_symlink() || is_reparse_point(&raw) {
        return Err(PortableArchiveError::ReparsePoint(name.to_owned()));
    }
    if !raw.is_file() {
        return Err(PortableArchiveError::Io(io::Error::other(format!(
            "已写出文件类型已变化：{name}"
        ))));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if raw.nlink() != 1 {
            return Err(PortableArchiveError::Io(io::Error::other(format!(
                "已写出文件链接数异常：{name}（{}）",
                raw.nlink()
            ))));
        }
    }
    if path_identity(path) != Some(expected_identity) {
        return Err(PortableArchiveError::Io(io::Error::other(format!(
            "已写出文件身份已变化：{name}"
        ))));
    }
    Ok(())
}

#[cfg(windows)]
fn open_existing_file_for_verification(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
}

#[cfg(target_os = "linux")]
fn open_existing_file_for_verification(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(0o400000)
        .open(path)
}

#[cfg(target_os = "macos")]
fn open_existing_file_for_verification(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(0x0100)
        .open(path)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn open_existing_file_for_verification(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).open(path)
}

#[cfg(not(any(windows, unix)))]
fn open_existing_file_for_verification(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).open(path)
}

#[cfg(windows)]
fn verify_open_file(
    file: &File,
    name: &str,
    expected_identity: FileIdentity,
    expected_size: u64,
) -> Result<(), PortableArchiveError> {
    let information = handle_information(file).ok_or_else(|| {
        PortableArchiveError::Io(io::Error::other(format!("无法确认已写出文件身份：{name}")))
    })?;
    if information.is_directory || information.is_reparse_point {
        return Err(PortableArchiveError::ReparsePoint(name.to_owned()));
    }
    if information.identity != expected_identity {
        return Err(PortableArchiveError::Io(io::Error::other(format!(
            "已写出文件身份已变化：{name}"
        ))));
    }
    if information.link_count != 1 {
        return Err(PortableArchiveError::Io(io::Error::other(format!(
            "已写出文件链接数异常：{name}（{}）",
            information.link_count
        ))));
    }
    if information.size != expected_size {
        return Err(PortableArchiveError::ChecksumMismatch(name.to_owned()));
    }
    Ok(())
}

#[cfg(unix)]
fn verify_open_file(
    file: &File,
    name: &str,
    expected_identity: FileIdentity,
    expected_size: u64,
) -> Result<(), PortableArchiveError> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(PortableArchiveError::Io(io::Error::other(format!(
            "已写出文件类型已变化：{name}"
        ))));
    }
    let identity = FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    };
    if identity != expected_identity {
        return Err(PortableArchiveError::Io(io::Error::other(format!(
            "已写出文件身份已变化：{name}"
        ))));
    }
    if metadata.nlink() != 1 {
        return Err(PortableArchiveError::Io(io::Error::other(format!(
            "已写出文件链接数异常：{name}（{}）",
            metadata.nlink()
        ))));
    }
    if metadata.len() != expected_size {
        return Err(PortableArchiveError::ChecksumMismatch(name.to_owned()));
    }
    Ok(())
}

#[cfg(not(any(windows, unix)))]
fn verify_open_file(
    _file: &File,
    _name: &str,
    _expected_identity: FileIdentity,
    _expected_size: u64,
) -> Result<(), PortableArchiveError> {
    Ok(())
}

fn read_chunk(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

fn compare_file_with_entry<C>(
    file: &mut File,
    entry: &mut impl Read,
    created: &CreatedFile,
    is_cancelled: &mut C,
) -> Result<(), PortableArchiveError>
where
    C: FnMut() -> bool,
{
    let mut file_buffer = [0u8; COPY_BUFFER_BYTES];
    let mut entry_buffer = [0u8; COPY_BUFFER_BYTES];
    let mut total = 0u64;
    loop {
        if is_cancelled() {
            return Err(PortableArchiveError::Cancelled);
        }
        let file_read = read_chunk(file, &mut file_buffer)?;
        if is_cancelled() {
            return Err(PortableArchiveError::Cancelled);
        }
        let entry_read = read_chunk(entry, &mut entry_buffer)
            .map_err(|error| map_read_error(created.name, error))?;
        if is_cancelled() {
            return Err(PortableArchiveError::Cancelled);
        }
        if file_read != entry_read {
            return Err(PortableArchiveError::ChecksumMismatch(
                created.name.to_owned(),
            ));
        }
        if file_read == 0 {
            break;
        }
        total += file_read as u64;
        if total > created.size {
            return Err(PortableArchiveError::EntryTooLarge {
                name: created.name.to_owned(),
                size: total,
                max: created.size,
            });
        }
        if file_buffer[..file_read] != entry_buffer[..entry_read] {
            return Err(PortableArchiveError::ChecksumMismatch(
                created.name.to_owned(),
            ));
        }
    }
    if total != created.size {
        return Err(PortableArchiveError::TruncatedEntry(
            created.name.to_owned(),
        ));
    }
    if is_cancelled() {
        return Err(PortableArchiveError::Cancelled);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
}

#[derive(Clone)]
struct DirectorySnapshot {
    path: PathBuf,
    identity: FileIdentity,
    raw_is_dir: bool,
    raw_is_symlink: bool,
    raw_is_reparse: bool,
}

struct CreatedFile {
    name: &'static str,
    path: PathBuf,
    identity: Option<FileIdentity>,
    index: usize,
    size: u64,
}

#[cfg(windows)]
struct HandleInformation {
    identity: FileIdentity,
    is_directory: bool,
    is_reparse_point: bool,
    link_count: u32,
    size: u64,
}

#[cfg(windows)]
struct DirectoryGuard {
    file: File,
}

#[cfg(windows)]
impl DirectoryGuard {
    fn open(snapshot: &DirectorySnapshot) -> Result<Self, PortableArchiveError> {
        Self::open_with_access(snapshot, false)
    }

    fn open_for_delete(snapshot: &DirectorySnapshot) -> Result<Self, PortableArchiveError> {
        Self::open_with_access(snapshot, true)
    }

    fn open_with_access(
        snapshot: &DirectorySnapshot,
        delete_access: bool,
    ) -> Result<Self, PortableArchiveError> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE,
        };

        let mut flags = FILE_FLAG_BACKUP_SEMANTICS.0;
        if !snapshot.raw_is_reparse {
            flags |= FILE_FLAG_OPEN_REPARSE_POINT.0;
        }
        let mut options = OpenOptions::new();
        options
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(flags);
        if delete_access {
            options.access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0);
        } else {
            options.read(true);
        }
        let file = options.open(&snapshot.path).map_err(|error| {
            PortableArchiveError::InvalidDestination(format!(
                "无法锁定目录句柄 {}：{error}",
                snapshot.path.display()
            ))
        })?;
        let guard = Self { file };
        guard
            .verify(snapshot)
            .map_err(PortableArchiveError::InvalidDestination)?;
        Ok(guard)
    }

    fn create_new(root: &Path) -> Result<(Self, DirectorySnapshot), PortableArchiveError> {
        let handle = match super::staging::create_locked_directory(root) {
            Ok(handle) => handle,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(PortableArchiveError::ExistingTarget(
                    PORTABLE_DIRECTORY.to_owned(),
                ));
            }
            Err(error) => return Err(PortableArchiveError::Io(error)),
        };
        let file = File::from(handle);
        let information = match handle_information(&file) {
            Some(information) => information,
            None => {
                return Err(PortableArchiveError::CleanupFailed {
                    cause: Box::new(PortableArchiveError::Io(io::Error::other(
                        "无法确认新建根目录身份",
                    ))),
                    reason: "无法确认新建根目录身份，未执行清理".to_owned(),
                });
            }
        };
        if !information.is_directory || information.is_reparse_point {
            return Err(PortableArchiveError::CleanupFailed {
                cause: Box::new(PortableArchiveError::InvalidDestination(format!(
                    "新建根目录不是普通目录：{}",
                    root.display()
                ))),
                reason: "新建根目录类型或重解析属性异常，未执行清理".to_owned(),
            });
        }
        let snapshot = DirectorySnapshot {
            path: root.to_path_buf(),
            identity: information.identity,
            raw_is_dir: true,
            raw_is_symlink: false,
            raw_is_reparse: false,
        };
        Ok((Self { file }, snapshot))
    }

    fn verify(&self, snapshot: &DirectorySnapshot) -> Result<(), String> {
        let information = handle_information(&self.file)
            .ok_or_else(|| format!("无法确认目录句柄身份：{}", snapshot.path.display()))?;
        if !information.is_directory || information.is_reparse_point {
            return Err(format!("目录句柄不是普通目录：{}", snapshot.path.display()));
        }
        if information.identity != snapshot.identity {
            return Err(format!("目录句柄身份已变化：{}", snapshot.path.display()));
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
#[test]
fn extraction_guard_binds_the_open_directory_to_its_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("package");
    let (guard, original) = DirectoryGuard::create_new(&root).unwrap();
    guard.verify(&original).unwrap();
    fs::rename(&root, dir.path().join("original")).unwrap();
    fs::create_dir(&root).unwrap();
    let other = capture_real_directory(&root, "replacement").unwrap();
    assert!(guard.verify(&other).is_err());
    assert!(guard.verify(&original).is_err());
    assert!(DirectoryGuard::open(&original).is_err());
    assert!(DirectoryGuard::open_for_delete(&original).is_err());
}

#[cfg(not(windows))]
struct DirectoryGuard(File);

#[cfg(not(windows))]
impl DirectoryGuard {
    fn open(snapshot: &DirectorySnapshot) -> Result<Self, PortableArchiveError> {
        let guard = Self(File::open(snapshot.path.join(".")).map_err(PortableArchiveError::Io)?);
        guard
            .verify(snapshot)
            .map_err(PortableArchiveError::InvalidDestination)?;
        Ok(guard)
    }

    fn open_for_delete(snapshot: &DirectorySnapshot) -> Result<Self, PortableArchiveError> {
        Self::open(snapshot)
    }

    fn create_new(root: &Path) -> Result<(Self, DirectorySnapshot), PortableArchiveError> {
        match fs::create_dir(root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(PortableArchiveError::ExistingTarget(
                    PORTABLE_DIRECTORY.to_owned(),
                ));
            }
            Err(error) => return Err(PortableArchiveError::Io(error)),
        }
        let unconfirmed = |cause| PortableArchiveError::CleanupFailed {
            cause: Box::new(cause),
            reason: "无法确认新建根目录身份，未执行清理".to_owned(),
        };
        let guard =
            Self(File::open(root.join(".")).map_err(|e| unconfirmed(PortableArchiveError::Io(e)))?);
        let snapshot = capture_real_directory(root, PORTABLE_DIRECTORY)
            .map_err(|reason| unconfirmed(PortableArchiveError::InvalidDestination(reason)))?;
        guard
            .verify(&snapshot)
            .map_err(|reason| unconfirmed(PortableArchiveError::InvalidDestination(reason)))?;
        Ok((guard, snapshot))
    }

    fn verify(&self, snapshot: &DirectorySnapshot) -> Result<(), String> {
        if handle_identity(&self.0) != Some(snapshot.identity) {
            return Err("目录句柄身份已变化".to_owned());
        }
        verify_directory(snapshot)
    }

    #[cfg(target_os = "linux")]
    fn open_new_child(&self, file_name: &str) -> Result<File, PortableArchiveError> {
        use std::os::unix::io::AsRawFd;

        validate_leaf_name(file_name)?;
        let anchored =
            PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd())).join(file_name);
        open_new_output_file(&anchored).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                PortableArchiveError::ExistingTarget(file_name.to_owned())
            } else {
                PortableArchiveError::Io(error)
            }
        })
    }

    #[cfg(target_os = "linux")]
    fn verify_created_file(
        &self,
        snapshot: &DirectorySnapshot,
        path: &Path,
        file: &File,
        name: &str,
        identity: FileIdentity,
    ) -> Result<(), PortableArchiveError> {
        self.verify(snapshot)
            .map_err(PortableArchiveError::InvalidDestination)?;
        verify_path_file(path, name, identity)?;
        verify_open_file(file, name, identity, 0)?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn validate_leaf_name(file_name: &str) -> Result<(), PortableArchiveError> {
    if file_name.is_empty()
        || file_name == "."
        || file_name == ".."
        || file_name
            .chars()
            .any(|character| matches!(character, '/' | '\\' | '\0'))
    {
        return Err(PortableArchiveError::InvalidDestination(
            "目标文件名无效".to_owned(),
        ));
    }
    let mut components = Path::new(file_name).components();
    if !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(PortableArchiveError::InvalidDestination(
            "目标文件名无效".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(windows)]
struct DirectoryGuards {
    guards: Vec<DirectoryGuard>,
}

#[cfg(windows)]
impl DirectoryGuards {
    fn acquire(snapshots: &[DirectorySnapshot]) -> Result<Self, PortableArchiveError> {
        let mut guards = Vec::with_capacity(snapshots.len());
        for snapshot in snapshots {
            guards.push(DirectoryGuard::open(snapshot)?);
        }
        Ok(Self { guards })
    }

    fn verify(&self, snapshots: &[DirectorySnapshot]) -> Result<(), String> {
        for (guard, snapshot) in self.guards.iter().zip(snapshots) {
            guard.verify(snapshot)?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
struct DirectoryGuards;

#[cfg(not(windows))]
impl DirectoryGuards {
    fn acquire(_snapshots: &[DirectorySnapshot]) -> Result<Self, PortableArchiveError> {
        Ok(Self)
    }

    fn verify(&self, _snapshots: &[DirectorySnapshot]) -> Result<(), String> {
        Ok(())
    }
}

fn validate_destination(
    destination: &Path,
) -> Result<Vec<DirectorySnapshot>, PortableArchiveError> {
    let metadata = match fs::symlink_metadata(destination) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(PortableArchiveError::InvalidDestination(
                "目标目录不存在".to_owned(),
            ));
        }
        Err(error) => return Err(PortableArchiveError::Io(error)),
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
        return Err(PortableArchiveError::InvalidDestination(
            "目标不是普通目录".to_owned(),
        ));
    }
    let mut snapshots = vec![capture_real_directory(destination, "目标目录")
        .map_err(PortableArchiveError::InvalidDestination)?];
    for ancestor in destination.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        let raw = fs::symlink_metadata(ancestor)?;
        let resolved = fs::metadata(ancestor)?;
        if !resolved.is_dir() {
            return Err(PortableArchiveError::InvalidDestination(
                "目标父级不是目录".to_owned(),
            ));
        }
        let identity = path_identity(ancestor).ok_or_else(|| {
            PortableArchiveError::InvalidDestination("无法确认目标父级身份".to_owned())
        })?;
        snapshots.push(DirectorySnapshot {
            path: ancestor.to_path_buf(),
            identity,
            raw_is_dir: raw.is_dir(),
            raw_is_symlink: raw.file_type().is_symlink(),
            raw_is_reparse: is_reparse_point(&raw),
        });
    }
    Ok(snapshots)
}

fn check_new_root(root: &Path) -> Result<(), PortableArchiveError> {
    match fs::symlink_metadata(root) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
                return Err(PortableArchiveError::ReparsePoint(
                    PORTABLE_DIRECTORY.to_owned(),
                ));
            }
            Err(PortableArchiveError::ExistingTarget(
                PORTABLE_DIRECTORY.to_owned(),
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(PortableArchiveError::Io(error)),
    }
}

fn capture_real_directory(path: &Path, label: &str) -> Result<DirectorySnapshot, String> {
    let raw = fs::symlink_metadata(path).map_err(|error| format!("{label}无法读取：{error}"))?;
    if !raw.is_dir() || raw.file_type().is_symlink() || is_reparse_point(&raw) {
        return Err(format!("{label}不是普通目录"));
    }
    let resolved = fs::metadata(path).map_err(|error| format!("{label}无法解析：{error}"))?;
    if !resolved.is_dir() {
        return Err(format!("{label}不是普通目录"));
    }
    let identity = path_identity(path).ok_or_else(|| format!("{label}无法确认身份"))?;
    Ok(DirectorySnapshot {
        path: path.to_path_buf(),
        identity,
        raw_is_dir: raw.is_dir(),
        raw_is_symlink: raw.file_type().is_symlink(),
        raw_is_reparse: is_reparse_point(&raw),
    })
}

fn verify_directory(snapshot: &DirectorySnapshot) -> Result<(), String> {
    let raw = fs::symlink_metadata(&snapshot.path)
        .map_err(|error| format!("目录链已变化或无法访问：{error}"))?;
    if raw.is_dir() != snapshot.raw_is_dir
        || raw.file_type().is_symlink() != snapshot.raw_is_symlink
        || is_reparse_point(&raw) != snapshot.raw_is_reparse
    {
        return Err("目录链身份已变化或为重解析点".to_owned());
    }
    let resolved =
        fs::metadata(&snapshot.path).map_err(|error| format!("目录链无法解析：{error}"))?;
    if !resolved.is_dir() || path_identity(&snapshot.path) != Some(snapshot.identity) {
        return Err("目录链解析目标已变化".to_owned());
    }
    Ok(())
}

fn verify_directories(snapshots: &[DirectorySnapshot]) -> Result<(), String> {
    for snapshot in snapshots {
        verify_directory(snapshot)?;
    }
    Ok(())
}

fn cleanup<H>(
    created_files: &[CreatedFile],
    root: &Path,
    root_snapshot: &DirectorySnapshot,
    destination_snapshot: &[DirectorySnapshot],
    cleanup_observer: &mut H,
) -> Result<(), String>
where
    H: FnMut(&Path),
{
    let destination_guards =
        DirectoryGuards::acquire(destination_snapshot).map_err(|error| error.to_string())?;
    let root_guard =
        DirectoryGuard::open_for_delete(root_snapshot).map_err(|error| error.to_string())?;
    verify_directories(destination_snapshot)?;
    destination_guards.verify(destination_snapshot)?;
    verify_directory(root_snapshot)?;
    root_guard.verify(root_snapshot)?;
    cleanup_observer(root);
    let mut failures = Vec::new();
    for created in created_files.iter().rev() {
        if let Err(reason) = remove_owned_file(created, cleanup_observer) {
            failures.push(reason);
        }
    }
    if failures.is_empty() {
        if let Err(reason) = root_guard.verify(root_snapshot) {
            failures.push(reason);
        } else if let Err(reason) = delete_directory(&root_guard, root) {
            failures.push(reason);
        }
    }
    drop(root_guard);
    drop(destination_guards);
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("；"))
    }
}

#[cfg(windows)]
fn delete_directory(guard: &DirectoryGuard, _root: &Path) -> Result<(), String> {
    mark_delete(&guard.file).map_err(|reason| format!("无法移除解压根目录：{reason}"))
}

#[cfg(not(windows))]
fn delete_directory(_guard: &DirectoryGuard, root: &Path) -> Result<(), String> {
    fs::remove_dir(root).map_err(|error| format!("无法移除解压根目录：{error}"))
}

fn created_root_failure<H>(
    root: &Path,
    destination_snapshot: &[DirectorySnapshot],
    root_snapshot: Option<&DirectorySnapshot>,
    cause: PortableArchiveError,
    cleanup_observer: &mut H,
) -> PortableArchiveError
where
    H: FnMut(&Path),
{
    let Some(root_snapshot) = root_snapshot else {
        return PortableArchiveError::CleanupFailed {
            cause: Box::new(cause),
            reason: "无法确认新建根目录身份，未执行清理".to_owned(),
        };
    };
    match cleanup(
        &[],
        root,
        root_snapshot,
        destination_snapshot,
        cleanup_observer,
    ) {
        Ok(()) => cause,
        Err(reason) => PortableArchiveError::CleanupFailed {
            cause: Box::new(cause),
            reason,
        },
    }
}

#[cfg(windows)]
fn remove_owned_file<H>(created: &CreatedFile, cleanup_observer: &mut H) -> Result<(), String>
where
    H: FnMut(&Path),
{
    let expected = created
        .identity
        .ok_or_else(|| format!("无法确认已创建文件身份：{}", created.name))?;
    let file = match open_owned_file_for_delete(&created.path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("无法打开已创建文件 {}：{error}", created.name)),
    };
    let information = handle_information(&file)
        .ok_or_else(|| format!("无法确认已创建文件身份：{}", created.name))?;
    if information.is_directory || information.is_reparse_point {
        return Err(format!("已创建文件类型已变化：{}", created.name));
    }
    if information.identity != expected {
        return Err(format!("已创建文件已被替换：{}", created.name));
    }
    if information.link_count != 1 {
        return Err(format!(
            "已创建文件存在硬链接：{}（{}）",
            created.name, information.link_count
        ));
    }
    cleanup_observer(&created.path);
    mark_delete(&file).map_err(|reason| format!("无法移除已创建文件 {}：{reason}", created.name))
}

#[cfg(windows)]
fn open_owned_file_for_delete(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
        FILE_SHARE_WRITE, SYNCHRONIZE,
    };

    OpenOptions::new()
        .read(true)
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
}

#[cfg(windows)]
fn mark_delete(file: &File) -> Result<(), String> {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileDispositionInfoEx, SetFileInformationByHandle, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS,
    };

    let flags = FILE_DISPOSITION_INFO_EX_FLAGS(
        FILE_DISPOSITION_FLAG_DELETE.0
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
    );
    let information = FILE_DISPOSITION_INFO_EX { Flags: flags };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfoEx,
            &information as *const _ as *const c_void,
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    }
    .map_err(|error| error.to_string())
}

#[cfg(not(windows))]
fn remove_owned_file<H>(created: &CreatedFile, cleanup_observer: &mut H) -> Result<(), String>
where
    H: FnMut(&Path),
{
    let expected = created
        .identity
        .ok_or_else(|| format!("无法确认已创建文件身份：{}", created.name))?;
    match fs::symlink_metadata(&created.path) {
        Ok(metadata) => {
            if !metadata.is_file()
                || metadata.file_type().is_symlink()
                || is_reparse_point(&metadata)
                || path_identity(&created.path) != Some(expected)
            {
                return Err(format!("已创建文件已被替换：{}", created.name));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.nlink() != 1 {
                    return Err(format!(
                        "已创建文件存在硬链接：{}（{}）",
                        created.name,
                        metadata.nlink()
                    ));
                }
            }
            cleanup_observer(&created.path);
            fs::remove_file(&created.path)
                .map_err(|error| format!("无法移除已创建文件 {}：{error}", created.name))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法核对已创建文件 {}：{error}", created.name)),
    }
}

#[cfg(windows)]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_metadata: &fs::Metadata) -> bool {
    false
}

#[cfg(windows)]
fn handle_information(file: &File) -> Option<HandleInformation> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT,
    };

    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut information) }.ok()?;
    let attributes = information.dwFileAttributes;
    Some(HandleInformation {
        identity: FileIdentity {
            device: u64::from(information.dwVolumeSerialNumber),
            inode: (u64::from(information.nFileIndexHigh) << 32)
                | u64::from(information.nFileIndexLow),
        },
        is_directory: attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        is_reparse_point: attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0,
        link_count: information.nNumberOfLinks,
        size: (u64::from(information.nFileSizeHigh) << 32) | u64::from(information.nFileSizeLow),
    })
}

#[cfg(windows)]
fn handle_identity(file: &File) -> Option<FileIdentity> {
    handle_information(file).map(|information| information.identity)
}

#[cfg(windows)]
fn path_identity(path: &Path) -> Option<FileIdentity> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
        .ok()?;
    handle_identity(&file)
}

#[cfg(unix)]
fn handle_identity(file: &File) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata().ok()?;
    Some(FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

#[cfg(unix)]
fn path_identity(path: &Path) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path).ok()?;
    Some(FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

#[cfg(not(any(windows, unix)))]
fn handle_identity(_file: &File) -> Option<FileIdentity> {
    None
}

#[cfg(not(any(windows, unix)))]
fn path_identity(_path: &Path) -> Option<FileIdentity> {
    None
}

struct EntryPlan {
    name: &'static str,
    index: usize,
    size: u64,
}

fn validate_entries(
    archive: &ZipArchive<impl Read + Seek>,
    names: &[&'static str],
) -> Result<Vec<EntryPlan>, PortableArchiveError> {
    let mut plans = Vec::with_capacity(names.len());
    let mut total = 0u64;
    for name in names {
        let index = archive
            .index_for_name_raw(name.as_bytes())
            .ok_or_else(|| PortableArchiveError::MissingEntry((*name).to_owned()))?;
        let entry = archive
            .by_index_data(index)
            .map_err(|error| PortableArchiveError::InvalidArchive(error.to_string()))?;
        if entry.encrypted() {
            return Err(PortableArchiveError::EncryptedEntry((*name).to_owned()));
        }
        match entry.compression() {
            CompressionMethod::Stored | CompressionMethod::Deflated => {}
            other => {
                return Err(PortableArchiveError::UnsupportedCompression {
                    name: (*name).to_owned(),
                    method: format!("{other:?}"),
                });
            }
        }
        let dos_attributes = entry.external_attributes() & 0xFFFF;
        let unix_type = entry.unix_mode().map_or(0, |mode| mode & 0o170000);
        if entry.is_dir()
            || entry.is_symlink()
            || (unix_type != 0 && unix_type != 0o100000)
            || dos_attributes & (0x10 | 0x400) != 0
        {
            return Err(PortableArchiveError::EntryTypeRejected((*name).to_owned()));
        }
        let size = entry.size();
        if size > MAX_PORTABLE_ARCHIVE_BYTES {
            return Err(PortableArchiveError::EntryTooLarge {
                name: (*name).to_owned(),
                size,
                max: MAX_PORTABLE_ARCHIVE_BYTES,
            });
        }
        total = total
            .checked_add(size)
            .ok_or(PortableArchiveError::ExtractedTooLarge {
                actual: u64::MAX,
                max: MAX_PORTABLE_EXTRACTED_BYTES,
            })?;
        if total > MAX_PORTABLE_EXTRACTED_BYTES {
            return Err(PortableArchiveError::ExtractedTooLarge {
                actual: total,
                max: MAX_PORTABLE_EXTRACTED_BYTES,
            });
        }
        if *name == PORTABLE_MARKER {
            if size != 0 {
                return Err(PortableArchiveError::NonEmptyMarker((*name).to_owned()));
            }
        } else if size == 0 {
            return Err(PortableArchiveError::EmptyEntry((*name).to_owned()));
        }
        plans.push(EntryPlan { name, index, size });
    }
    Ok(plans)
}

fn is_program(name: &str) -> bool {
    name == PORTABLE_DESKTOP_PROGRAM || name == PORTABLE_GATEWAY_PROGRAM
}

fn check_program(header: &[u8], desktop: bool) -> bool {
    if header.len() < 64 || !header.starts_with(b"MZ") {
        return false;
    }
    let start = u32::from_le_bytes([header[60], header[61], header[62], header[63]]) as usize;
    if start < 64 || start + 24 + 112 > header.len() {
        return false;
    }
    let signature = &header[start..start + 4];
    let machine = u16::from_le_bytes([header[start + 4], header[start + 5]]);
    let size = u16::from_le_bytes([header[start + 20], header[start + 21]]);
    let flags = u16::from_le_bytes([header[start + 22], header[start + 23]]);
    let magic = u16::from_le_bytes([header[start + 24], header[start + 25]]);
    if signature != b"PE\0\0"
        || machine != 0x8664
        || magic != 0x20B
        || size < 112
        || flags & 2 == 0
        || flags & 0x2000 != 0
        || start + 24 + usize::from(size) > header.len()
    {
        return false;
    }
    let subsystem = u16::from_le_bytes([header[start + 24 + 68], header[start + 24 + 69]]);
    subsystem == if desktop { 2 } else { 3 }
}

fn map_read_error(name: &str, error: io::Error) -> PortableArchiveError {
    if error.kind() == io::ErrorKind::InvalidData && error.to_string().contains("checksum") {
        return PortableArchiveError::ChecksumMismatch(name.to_owned());
    }
    if error.kind() == io::ErrorKind::UnexpectedEof {
        return PortableArchiveError::TruncatedEntry(name.to_owned());
    }
    PortableArchiveError::InvalidArchive(format!("{name}: {error}"))
}

fn validate_names(
    archive: &ZipArchive<impl Read + Seek>,
) -> Result<Vec<&'static str>, PortableArchiveError> {
    if archive.has_duplicate_names() {
        return Err(PortableArchiveError::DuplicateEntry);
    }
    let mut seen_lower = std::collections::BTreeSet::new();
    let mut present = std::collections::BTreeSet::new();
    for raw in archive.file_names_raw() {
        let name = std::str::from_utf8(raw).map_err(|_| {
            PortableArchiveError::UnsafeName(String::from_utf8_lossy(raw).into_owned())
        })?;
        if name.ends_with('/') {
            return Err(PortableArchiveError::EntryTypeRejected(name.to_owned()));
        }
        validate_entry_name(name)?;
        let lower = name.to_ascii_lowercase();
        if !seen_lower.insert(lower.clone()) {
            return Err(PortableArchiveError::CaseAlias(name.to_owned()));
        }
        match PORTABLE_ENTRY_NAMES
            .iter()
            .find(|expected| **expected == name)
        {
            Some(expected) => {
                present.insert(*expected);
            }
            None => {
                if PORTABLE_ENTRY_NAMES
                    .iter()
                    .any(|expected| expected.to_ascii_lowercase() == lower)
                {
                    return Err(PortableArchiveError::CaseVariant(name.to_owned()));
                }
                return Err(PortableArchiveError::UnexpectedEntry(name.to_owned()));
            }
        }
    }
    for expected in PORTABLE_ENTRY_NAMES {
        if !present.contains(expected) {
            return Err(PortableArchiveError::MissingEntry(expected.to_owned()));
        }
    }
    Ok(PORTABLE_ENTRY_NAMES.to_vec())
}

fn validate_entry_name(name: &str) -> Result<(), PortableArchiveError> {
    let unsafe_name = || PortableArchiveError::UnsafeName(name.to_owned());
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(unsafe_name());
    }
    if name.contains('\\') || name.contains(':') || name.starts_with('/') {
        return Err(unsafe_name());
    }
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." || is_device_name(part) {
            return Err(unsafe_name());
        }
    }
    Ok(())
}

fn is_device_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    matches!(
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
    )
}
