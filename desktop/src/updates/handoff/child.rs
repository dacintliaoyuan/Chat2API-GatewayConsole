use super::guard::{self, pinned, protect, require, Hash};
use crate::updates::{archive, staging, UpdateAttachment, UpdateVersion};
use std::fs::{self, File};
use std::io;
use std::io::{Read, Seek};
use std::path::Path;

pub(super) fn resume_packet(version: UpdateVersion) -> Vec<u8> {
    format!("UMSTART1\n{version}\n").into_bytes()
}

pub(super) fn check_resume(reader: &mut impl Read, expected: UpdateVersion) -> io::Result<()> {
    let packet = resume_packet(expected);
    let mut actual = vec![0; packet.len()];
    reader.read_exact(&mut actual)?;
    require(packet == actual)
}

pub(super) fn checked_file(path: &Path, expected: &UpdateAttachment) -> io::Result<File> {
    let mut file = pinned(path)?;
    require(file.metadata()?.len() == expected.size)?;
    require(guard::hash(&mut file)? == *expected.sha256.as_bytes())?;
    require(file.metadata()?.len() == expected.size)?;
    staging::validate_handoff_file(&file)?;
    file.rewind()?;
    Ok(file)
}

// 同一份只读 ZIP 既用于解压，也用于取得签名覆盖的每个目标文件摘要。
// 启动前再锁定并比对落盘内容，不能只信任解压目录里的首份快照。
pub(super) struct PortableProof(Vec<(&'static str, u64, Hash)>);

impl PortableProof {
    pub(super) fn from_archive(file: &File) -> io::Result<Self> {
        staging::validate_handoff_file(file)?;
        let archive_len = file.metadata()?.len();
        require(archive_len > 0 && archive_len <= archive::MAX_PORTABLE_ARCHIVE_BYTES)?;
        let mut source = file;
        source.rewind()?;
        let mut zip = zip::ZipArchive::new(source).map_err(io::Error::other)?;
        require(zip.len() == archive::PORTABLE_ENTRY_NAMES.len())?;
        require(!zip.has_duplicate_names())?;
        zip.validate_header_consistency()
            .map_err(io::Error::other)?;
        let mut raw_names = std::collections::BTreeSet::new();
        for raw in zip.file_names_raw() {
            let name = std::str::from_utf8(raw).map_err(|_| io::ErrorKind::InvalidData)?;
            require(
                archive::PORTABLE_ENTRY_NAMES
                    .iter()
                    .any(|expected| *expected == name),
            )?;
            require(raw_names.insert(name))?;
        }
        require(raw_names.len() == archive::PORTABLE_ENTRY_NAMES.len())?;
        let mut left = archive::MAX_PORTABLE_EXTRACTED_BYTES;
        let mut hashes = Vec::with_capacity(zip.len());
        for name in archive::PORTABLE_ENTRY_NAMES {
            let index = zip
                .index_for_name_raw(name.as_bytes())
                .ok_or(io::ErrorKind::InvalidData)?;
            let entry = zip
                .by_index_with_options(
                    index,
                    zip::ZipReadOptions::new().enforce_header_consistency(true),
                )
                .map_err(io::Error::other)?;
            require(!entry.encrypted())?;
            match entry.compression() {
                zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated => {}
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
            let dos_attributes = entry.external_attributes() & 0xFFFF;
            let unix_type = entry.unix_mode().map_or(0, |mode| mode & 0o170000);
            require(
                !entry.is_dir()
                    && !entry.is_symlink()
                    && (unix_type == 0 || unix_type == 0o100000)
                    && dos_attributes & (0x10 | 0x400) == 0,
            )?;
            let size = entry.size();
            require(size <= left)?;
            if name == archive::PORTABLE_MARKER {
                require(size == 0)?;
            } else {
                require(size > 0)?;
            }
            let mut limited = entry.take(size + 1);
            let hash = guard::hash(&mut limited)?;
            require(limited.limit() == 1)?;
            left -= size;
            let (_, base) = name.split_once('/').ok_or(io::ErrorKind::InvalidData)?;
            hashes.push((base, size, hash));
        }
        Ok(Self(hashes))
    }

    pub(super) fn lock_matches(&self, root: &Path) -> io::Result<Vec<File>> {
        let _root = protect(root)?;
        self.0
            .iter()
            .map(|(name, size, expected)| {
                let mut f = pinned(&root.join(name))?;
                require(f.metadata()?.len() == *size)?;
                require(guard::hash(&mut f)? == *expected)?;
                staging::validate_handoff_file(&f)?;
                Ok(f)
            })
            .collect()
    }

    pub(super) fn remove_extracted(&self, root: &Path) -> io::Result<()> {
        let held = protect(root)?;
        let mut failure = None;
        for (name, _, expected) in &self.0 {
            match guard::remove_matching(&root.join(name), *expected) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    if failure.is_none() {
                        failure = Some(e);
                    }
                }
            }
        }
        drop(held);
        let removed = fs::remove_dir(root);
        match (failure, removed) {
            (Some(error), _) => Err(error),
            (None, result) => result,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::AttachmentKind;
    use std::io::{Cursor, Read, Write};

    fn portable_zip_bytes() -> Vec<u8> {
        let mut buffer = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buffer);
            for name in archive::PORTABLE_ENTRY_NAMES {
                zip.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                let content = if name == archive::PORTABLE_MARKER {
                    b"".as_slice()
                } else {
                    name.as_bytes()
                };
                zip.write_all(content).unwrap();
            }
            zip.finish().unwrap();
        }
        buffer.into_inner()
    }

    fn write_extracted(root: &Path, archive_bytes: &[u8]) {
        fs::create_dir_all(root).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(archive_bytes)).unwrap();
        for name in archive::PORTABLE_ENTRY_NAMES {
            let mut entry = zip.by_name(name).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            let (_, base) = name.split_once('/').unwrap();
            fs::write(root.join(base), content).unwrap();
        }
    }

    #[cfg(windows)]
    fn create_junction(link: &Path, target: &Path) {
        use std::ffi::c_void;
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null_mut;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        };

        const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
        #[link(name = "kernel32")]
        extern "system" {
            fn DeviceIoControl(
                device: *mut c_void,
                code: u32,
                input: *const c_void,
                input_len: u32,
                output: *mut c_void,
                output_len: u32,
                returned: *mut u32,
                overlapped: *mut c_void,
            ) -> i32;
        }

        let wide = |path: &Path| {
            path.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let link_wide = wide(link);
        let target_abs = fs::canonicalize(target).unwrap();
        let target_text = target_abs.to_string_lossy();
        let target_clean = target_text.strip_prefix(r"\\?\").unwrap_or(&target_text);
        let substitute = format!("\\??\\{target_clean}");
        let substitute_units = substitute.encode_utf16().collect::<Vec<u16>>();
        let print_units = target_clean.encode_utf16().collect::<Vec<u16>>();
        let substitute_bytes = substitute_units.len() * 2;
        let print_bytes = print_units.len() * 2;
        let mut data = Vec::new();
        data.extend_from_slice(&0xA0000003u32.to_le_bytes());
        let reparse_len = 8 + substitute_bytes + 2 + print_bytes + 2;
        data.extend_from_slice(&(reparse_len as u16).to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&(substitute_bytes as u16).to_le_bytes());
        data.extend_from_slice(&((substitute_bytes + 2) as u16).to_le_bytes());
        data.extend_from_slice(&(print_bytes as u16).to_le_bytes());
        for unit in substitute_units {
            data.extend_from_slice(&unit.to_le_bytes());
        }
        data.extend_from_slice(&0u16.to_le_bytes());
        for unit in print_units {
            data.extend_from_slice(&unit.to_le_bytes());
        }
        data.extend_from_slice(&0u16.to_le_bytes());

        fs::create_dir(link).unwrap();
        let handle = unsafe {
            CreateFileW(
                PCWSTR(link_wide.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0),
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(
                    FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0,
                ),
                None,
            )
        }
        .expect("打开目录以创建重解析点");
        let mut returned = 0u32;
        let result = unsafe {
            DeviceIoControl(
                handle.0,
                FSCTL_SET_REPARSE_POINT,
                data.as_ptr().cast(),
                data.len() as u32,
                null_mut(),
                0,
                &mut returned,
                null_mut(),
            )
        };
        let _ = unsafe { CloseHandle(handle) };
        assert_ne!(result, 0, "创建目录 junction");
    }

    #[test]
    fn the_ready_signal_is_bound_to_the_requested_program_version() {
        let v = UpdateVersion::parse("1.1.0-rc.3").unwrap();
        let bytes = resume_packet(v);
        assert!(check_resume(&mut bytes.as_slice(), v).is_ok());
        assert!(check_resume(
            &mut bytes.as_slice(),
            UpdateVersion::parse("1.1.0").unwrap()
        )
        .is_err());
        for index in 0..bytes.len() {
            assert!(check_resume(&mut &bytes[..index], v).is_err());
        }
    }

    #[test]
    fn a_changed_payload_is_not_started_or_deleted_as_our_download() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("release.zip");
        fs::write(&p, b"original").unwrap();
        let a = UpdateAttachment {
            kind: AttachmentKind::Portable,
            name: super::super::super::UPDATE_PORTABLE_ASSET,
            sha256: super::super::super::Sha256Digest::from_bytes(guard::proof(&p).unwrap()),
            size: 8,
        };
        let mut file = checked_file(&p, &a).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"original");
        assert!(fs::write(&p, b"replaced").is_err());
        drop(file);
        fs::write(&p, b"replaced").unwrap();
        assert!(checked_file(&p, &a).is_err());
        assert!(guard::remove_matching(&p, *a.sha256.as_bytes()).is_err());
        assert_eq!(fs::read(p).unwrap(), b"replaced");
    }

    #[test]
    fn all_payload_files_are_rechecked_against_the_signed_zip_before_start() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("UM2API");
        fs::create_dir(&root).unwrap();
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for name in archive::PORTABLE_ENTRY_NAMES {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            let content = if name == archive::PORTABLE_MARKER {
                b"".as_slice()
            } else {
                name.as_bytes()
            };
            zip.write_all(content).unwrap();
            fs::write(tmp.path().join(name), content).unwrap();
        }
        let file = zip.finish().unwrap();
        let hashes = PortableProof::from_archive(&file).unwrap();
        let pinned = hashes.lock_matches(&root).unwrap();
        assert!(fs::write(root.join("um-gateway.exe"), b"altered").is_err());
        drop(pinned);
        fs::write(root.join("um-gateway.exe"), b"altered").unwrap();
        assert!(hashes.lock_matches(&root).is_err());
        assert!(hashes.remove_extracted(&root).is_err());
        assert_eq!(fs::read(root.join("um-gateway.exe")).unwrap(), b"altered");
        assert!(!root.join("UM2API.exe").exists());
    }

    #[test]
    fn from_archive_rejects_hardlinked_and_non_regular_archives() {
        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("release.zip");
        fs::write(&archive_path, portable_zip_bytes()).unwrap();
        let linked = tmp.path().join("linked.zip");
        fs::hard_link(&archive_path, &linked).unwrap();
        let hardlinked = File::open(&linked).unwrap();
        assert!(PortableProof::from_archive(&hardlinked).is_err());

        let mut buffer = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buffer);
            zip.add_symlink(
                archive::PORTABLE_DESKTOP_PROGRAM,
                "target.exe",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            for name in &archive::PORTABLE_ENTRY_NAMES[1..] {
                zip.start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                let content = if *name == archive::PORTABLE_MARKER {
                    b"".as_slice()
                } else {
                    name.as_bytes()
                };
                zip.write_all(content).unwrap();
            }
            zip.finish().unwrap();
        }
        let symlink_path = tmp.path().join("symlink-entry.zip");
        fs::write(&symlink_path, buffer.into_inner()).unwrap();
        let symlink_archive = File::open(&symlink_path).unwrap();
        assert!(PortableProof::from_archive(&symlink_archive).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn lock_matches_rejects_reparse_root() {
        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("release.zip");
        let archive_bytes = portable_zip_bytes();
        fs::write(&archive_path, &archive_bytes).unwrap();
        let proof = PortableProof::from_archive(&File::open(&archive_path).unwrap()).unwrap();
        let target = tmp.path().join("target");
        write_extracted(&target, &archive_bytes);
        let root = tmp.path().join("root");
        create_junction(&root, &target);

        assert!(proof.lock_matches(&root).is_err());
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn lock_matches_holds_handles_and_rejects_payload_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("release.zip");
        let archive_bytes = portable_zip_bytes();
        fs::write(&archive_path, &archive_bytes).unwrap();
        let proof = PortableProof::from_archive(&File::open(&archive_path).unwrap()).unwrap();
        let root = tmp.path().join("root");
        write_extracted(&root, &archive_bytes);

        let held = proof.lock_matches(&root).unwrap();
        let gateway = root.join("um-gateway.exe");
        assert!(fs::write(&gateway, b"altered").is_err());
        assert!(fs::remove_file(&gateway).is_err());
        drop(held);

        let original = fs::read(&gateway).unwrap();
        let mut replaced = original.clone();
        replaced[0] ^= 0x20;
        assert_eq!(replaced.len(), original.len());
        fs::write(&gateway, &replaced).unwrap();
        assert!(proof.lock_matches(&root).is_err());

        fs::write(&gateway, &original).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&gateway)
            .unwrap()
            .set_len((original.len() - 1) as u64)
            .unwrap();
        assert!(proof.lock_matches(&root).is_err());

        fs::write(&gateway, &original).unwrap();
        let readme = root.join("Readme.txt");
        fs::remove_file(&readme).unwrap();
        fs::create_dir(&readme).unwrap();
        assert!(proof.lock_matches(&root).is_err());
        fs::remove_dir(&readme).unwrap();
        fs::write(&readme, archive::PORTABLE_README.as_bytes()).unwrap();

        #[cfg(windows)]
        {
            let reparse_target = tmp.path().join("reparse-target");
            fs::create_dir(&reparse_target).unwrap();
            fs::remove_file(&readme).unwrap();
            create_junction(&readme, &reparse_target);
            assert!(proof.lock_matches(&root).is_err());
            fs::remove_dir(&readme).unwrap();
            fs::write(&readme, archive::PORTABLE_README.as_bytes()).unwrap();
        }

        let linked = tmp.path().join("linked-gateway.exe");
        fs::hard_link(&gateway, &linked).unwrap();
        assert!(proof.lock_matches(&root).is_err());
        fs::remove_file(&linked).unwrap();
        assert!(proof.lock_matches(&root).is_ok());
    }

    #[test]
    fn remove_extracted_preserves_unknown_and_replaced_files() {
        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("release.zip");
        let archive_bytes = portable_zip_bytes();
        fs::write(&archive_path, &archive_bytes).unwrap();
        let proof = PortableProof::from_archive(&File::open(&archive_path).unwrap()).unwrap();

        let root = tmp.path().join("unknown");
        write_extracted(&root, &archive_bytes);
        let foreign = root.join("foreign.bin");
        fs::write(&foreign, b"foreign").unwrap();
        assert!(proof.remove_extracted(&root).is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
        assert!(!root.join("UM2API.exe").exists());
        assert!(!root.join("um-gateway.exe").exists());

        let replaced_root = tmp.path().join("replaced");
        write_extracted(&replaced_root, &archive_bytes);
        let replaced_path = replaced_root.join("um-gateway.exe");
        let original = fs::read(&replaced_path).unwrap();
        let mut replaced = original.clone();
        replaced[0] ^= 0x20;
        fs::write(&replaced_path, &replaced).unwrap();
        assert!(proof.remove_extracted(&replaced_root).is_err());
        assert_eq!(fs::read(&replaced_path).unwrap(), replaced);
        assert!(!replaced_root.join("UM2API.exe").exists());
    }
}
