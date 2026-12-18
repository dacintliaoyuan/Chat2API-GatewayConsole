//! 只接触随机私有目录中的助手与已校验的附件，不按路径递归清理。
use crate::updates::staging;
use ring::digest;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
};

pub(super) const PREFIX: &str = ".um2api-install-";
pub(super) const RUNNER: &str = "runner.exe";
pub(super) const MAIN: &str = "UM2API.exe";

pub(super) fn require(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

pub(super) fn runner_dir(image: &Path) -> io::Result<&Path> {
    let dir = image.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let id = dir
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|s| s.strip_prefix(PREFIX))
        .ok_or(io::ErrorKind::InvalidInput)?;
    require(
        image.file_name() == Some(RUNNER.as_ref())
            && id.len() == 32
            && id.bytes().all(|b| b.is_ascii_hexdigit()),
    )?;
    Ok(dir)
}

pub(super) fn protect(path: &Path) -> io::Result<Vec<OwnedHandle>> {
    staging::hold_directories(path).map_err(|_| io::ErrorKind::PermissionDenied.into())
}

pub(super) struct PrivateDir {
    path: PathBuf,
    held: Vec<OwnedHandle>,
    keep: bool,
}

impl PrivateDir {
    pub(super) fn new(root: &Path) -> io::Result<Self> {
        let mut held = protect(root)?;
        let mut id = [0u8; 16];
        getrandom::getrandom(&mut id).map_err(|_| io::ErrorKind::Other)?;
        let id = id.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let path = root.join(format!("{PREFIX}{id}"));
        held.push(staging::create_helper_directory(&path)?);
        let dir = Self {
            held,
            path,
            keep: false,
        };
        staging::secure_directory(&dir.path)?;
        if fs::read_dir(&dir.path)?.next().is_some() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(dir)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
    pub(super) fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = staging::remove_helper_directory(&self.path, std::mem::take(&mut self.held));
        }
    }
}

pub(super) type Hash = [u8; 32];

pub(super) fn hash(reader: &mut impl Read) -> io::Result<Hash> {
    let mut context = digest::Context::new(&digest::SHA256);
    let mut chunk = [0; 64 * 1024];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => context.update(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(context.finish().as_ref().try_into().expect("SHA-256"))
}

fn open(path: &Path, access: u32, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(create)
        .create_new(create)
        .access_mode(access)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    staging::validate_handoff_file(&file)?;
    Ok(file)
}

pub(super) fn pinned(path: &Path) -> io::Result<File> {
    open(path, FILE_GENERIC_READ.0, false)
}

pub(super) fn proof(path: &Path) -> io::Result<Hash> {
    hash(&mut pinned(path)?)
}

pub(super) fn remove_matching(path: &Path, digest: Hash) -> io::Result<()> {
    let mut held = open(path, FILE_GENERIC_READ.0 | DELETE.0, false)?;
    require(hash(&mut held)? == digest)?;
    staging::delete_handoff_file(&held)
}

pub(super) struct CopyFile {
    pub(super) path: PathBuf,
    pub(super) digest: Hash,
    held: Option<File>,
    keep: bool,
}

impl CopyFile {
    pub(super) fn prepare(
        path: PathBuf,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<Self> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let _parent = protect(parent)?;
        let mut file = open(
            &path,
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0 | DELETE.0,
            true,
        )?;
        let result = (|| {
            write(&mut file)?;
            file.flush()?;
            file.sync_all()?;
            staging::validate_handoff_file(&file)?;
            let size = file.metadata()?.len();
            file.rewind()?;
            hash(&mut file).map(|digest| (digest, size))
        })();
        let (digest, size) = match result {
            Ok(proof) => proof,
            Err(err) => {
                let _ = staging::delete_handoff_file(&file);
                return Err(err);
            }
        };
        // Windows 创建进程前必须关闭写句柄。重开后校验内容，并维持禁止写入及删除。
        drop(file);
        let mut held = pinned(&path)?;
        require(held.metadata()?.len() == size)?;
        require(hash(&mut held)? == digest)?;
        staging::validate_handoff_file(&held)?;
        Ok(Self {
            path,
            digest,
            held: Some(held),
            keep: false,
        })
    }
    pub(super) fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for CopyFile {
    fn drop(&mut self) {
        self.held.take();
        if !self.keep {
            let _ = remove_matching(&self.path, self.digest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helper_requires_a_generated_directory_and_its_fixed_name() {
        let path = PathBuf::from(format!(r"C:\App\{PREFIX}{}\runner.exe", "a".repeat(32)));
        assert!(runner_dir(&path).is_ok());
        assert!(runner_dir(Path::new(r"C:\App\runner.exe")).is_err());
        assert!(runner_dir(&path.with_file_name("other.exe")).is_err());
    }
    #[test]
    fn handoff_guards_remove_only_their_own_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = PrivateDir::new(tmp.path()).unwrap();
        let path = dir.path().join(RUNNER);
        let copy = CopyFile::prepare(path.clone(), |f| f.write_all(b"verified")).unwrap();
        assert!(fs::write(&path, b"replaced").is_err());
        assert!(fs::remove_file(&path).is_err());
        let original = copy.digest;
        drop(copy);
        assert!(!path.exists());
        fs::write(&path, b"other").unwrap();
        assert!(remove_matching(&path, original).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"other");
        let p = dir.path().to_owned();
        drop(dir);
        assert!(p.exists());
    }
    #[test]
    fn preparation_failure_does_not_leave_a_partial_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = PrivateDir::new(tmp.path()).unwrap();
        let path = dir.path().join(RUNNER);
        let result = CopyFile::prepare(path.clone(), |f| {
            f.write_all(b"partial")?;
            Err(io::ErrorKind::InvalidData.into())
        });
        assert!(result.is_err());
        assert!(!path.exists());
    }

    #[test]
    fn pinned_and_remove_matching_reject_replaced_truncated_hardlinked_and_fake_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = PrivateDir::new(tmp.path()).unwrap();
        let path = dir.path().join(RUNNER);
        fs::write(&path, b"verified").unwrap();
        let digest = proof(&path).unwrap();
        assert!(pinned(&path).is_ok());

        let mut replaced = b"verified".to_vec();
        replaced[0] ^= 0x20;
        fs::write(&path, &replaced).unwrap();
        assert!(pinned(&path).is_ok());
        assert!(remove_matching(&path, digest).is_err());
        assert_eq!(fs::read(&path).unwrap(), replaced);

        fs::write(&path, b"verified").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(4)
            .unwrap();
        assert!(remove_matching(&path, digest).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"veri");

        fs::write(&path, b"verified").unwrap();
        let linked = dir.path().join("linked.exe");
        fs::hard_link(&path, &linked).unwrap();
        assert!(pinned(&path).is_err());
        assert!(remove_matching(&path, digest).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"verified");
        fs::remove_file(&linked).unwrap();

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(pinned(&path).is_err());
        assert!(remove_matching(&path, digest).is_err());
        fs::remove_dir(&path).unwrap();
    }

    #[test]
    fn prepared_helper_blocks_same_length_rewrite_truncate_and_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = PrivateDir::new(tmp.path()).unwrap();
        let path = dir.path().join(RUNNER);
        let copy = CopyFile::prepare(path.clone(), |f| f.write_all(b"verified")).unwrap();
        let mut same_length = b"verified".to_vec();
        same_length[0] ^= 0x20;
        assert!(fs::write(&path, &same_length).is_err());
        assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
        assert!(fs::remove_file(&path).is_err());
        drop(copy);
        assert!(!path.exists());
    }

    #[test]
    fn private_directory_handoff_accepts_a_second_reader_and_then_cleans_up() {
        let temp = tempfile::tempdir().unwrap();
        let dir = PrivateDir::new(temp.path()).unwrap();
        let path = dir.path().to_owned();
        let second = protect(&path).unwrap();
        assert!(fs::rename(&path, temp.path().join("moved")).is_err());
        drop(second);
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn private_directory_cleanup_never_follows_a_mismatched_empty_path() {
        let temp = tempfile::tempdir().unwrap();
        let mut dir = PrivateDir::new(temp.path()).unwrap();
        let original = dir.path().to_owned();
        let other = temp.path().join("unrelated");
        fs::create_dir(&other).unwrap();
        // 模拟清理时路径已指向另一个目录，句柄仍标识第一次创建的目录。
        dir.path = other.clone();
        drop(dir);
        assert!(other.is_dir());
        assert!(original.is_dir());
    }

    #[test]
    fn private_directory_preserves_unknown_files_and_rejects_cleanup_of_non_owned_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = PrivateDir::new(tmp.path()).unwrap();
        let foreign = dir.path().join("foreign.bin");
        fs::write(&foreign, b"foreign").unwrap();
        let p = dir.path().to_owned();
        drop(dir);
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
        assert!(p.exists());
    }
}
