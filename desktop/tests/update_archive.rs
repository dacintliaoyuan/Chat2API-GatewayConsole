#[path = "../src/updates/archive.rs"]
mod archive;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../src/updates/staging.rs"]
mod staging;

use std::fs;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, System, ZipWriter};

use archive::PortableArchiveError;

const README_BYTES: &[u8] = b"UM2API local preview\r\n";

fn program_header(subsystem: u16) -> Vec<u8> {
    let mut header = vec![0u8; 1024];
    header[0] = b'M';
    header[1] = b'Z';
    header[60..64].copy_from_slice(&64u32.to_le_bytes());
    let start = 64usize;
    header[start..start + 4].copy_from_slice(b"PE\0\0");
    header[start + 4..start + 6].copy_from_slice(&0x8664u16.to_le_bytes());
    header[start + 20..start + 22].copy_from_slice(&112u16.to_le_bytes());
    header[start + 22..start + 24].copy_from_slice(&2u16.to_le_bytes());
    header[start + 24..start + 26].copy_from_slice(&0x20Bu16.to_le_bytes());
    header[start + 24 + 68..start + 24 + 70].copy_from_slice(&subsystem.to_le_bytes());
    header
}

fn third_party_zip() -> Vec<u8> {
    let mut buffer = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buffer);
        writer
            .start_file(
                "manifest.json",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .expect("start nested manifest");
        writer
            .write_all(br#"{"schema_version":1}"#)
            .expect("write nested manifest");
        writer.finish().expect("finish nested archive");
    }
    buffer.into_inner()
}

fn valid_entries() -> Vec<(&'static str, Vec<u8>, CompressionMethod)> {
    vec![
        (
            "UM2API/UM2API.exe",
            program_header(2),
            CompressionMethod::Deflated,
        ),
        (
            "UM2API/um-gateway.exe",
            program_header(3),
            CompressionMethod::Deflated,
        ),
        (
            "UM2API/ThirdParty.zip",
            third_party_zip(),
            CompressionMethod::Deflated,
        ),
        (
            "UM2API/Readme.txt",
            README_BYTES.to_vec(),
            CompressionMethod::Deflated,
        ),
        (
            "UM2API/portable.flag",
            Vec::new(),
            CompressionMethod::Deflated,
        ),
    ]
}

fn build_zip(entries: &[(&str, Vec<u8>, CompressionMethod)]) -> Vec<u8> {
    let mut buffer = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buffer);
        for (name, data, method) in entries {
            writer
                .start_file(
                    *name,
                    SimpleFileOptions::default().compression_method(*method),
                )
                .expect("start entry");
            writer.write_all(data).expect("write entry");
        }
        writer.finish().expect("finish archive");
    }
    buffer.into_inner()
}

fn replace_name(mut archive: Vec<u8>, from: &str, to: &str) -> Vec<u8> {
    assert_eq!(from.len(), to.len(), "replacement must keep zip offsets");
    let from = from.as_bytes();
    let to = to.as_bytes();
    let mut index = 0;
    while index + from.len() <= archive.len() {
        if &archive[index..index + from.len()] == from {
            archive[index..index + from.len()].copy_from_slice(to);
        }
        index += 1;
    }
    archive
}

fn record_offset(
    archive: &[u8],
    signature: &[u8; 4],
    name_len_offset: usize,
    name_offset: usize,
    name: &str,
) -> usize {
    let needle = name.as_bytes();
    let mut index = 0;
    while index + name_offset + needle.len() <= archive.len() {
        if &archive[index..index + 4] == signature {
            let name_len = u16::from_le_bytes([
                archive[index + name_len_offset],
                archive[index + name_len_offset + 1],
            ]) as usize;
            if index + name_offset + name_len <= archive.len()
                && &archive[index + name_offset..index + name_offset + name_len] == needle
            {
                return index;
            }
        }
        index += 1;
    }
    panic!("record not found: {name}");
}

fn local_offset(archive: &[u8], name: &str) -> usize {
    record_offset(archive, b"PK\x03\x04", 26, 30, name)
}

fn central_offset(archive: &[u8], name: &str) -> usize {
    record_offset(archive, b"PK\x01\x02", 28, 46, name)
}

fn patch_u16(archive: &mut [u8], offset: usize, value: u16) {
    archive[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn patch_u32(archive: &mut [u8], offset: usize, value: u32) {
    archive[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn patch_entry_u16(archive: &mut [u8], name: &str, local: usize, central: usize, value: u16) {
    let local = local_offset(archive, name) + local;
    let central = central_offset(archive, name) + central;
    patch_u16(archive, local, value);
    patch_u16(archive, central, value);
}

fn patch_entry_u32(archive: &mut [u8], name: &str, local: usize, central: usize, value: u32) {
    let local = local_offset(archive, name) + local;
    let central = central_offset(archive, name) + central;
    patch_u32(archive, local, value);
    patch_u32(archive, central, value);
}

#[test]
fn extracts_valid_portable_archive_and_keeps_unrelated_content() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    fs::create_dir(destination.join("data")).expect("create data dir");
    fs::create_dir(destination.join("userdata")).expect("create userdata dir");
    fs::write(destination.join("data/ledger.bin"), b"ledger").expect("write ledger");
    fs::write(destination.join("userdata/session.json"), b"session").expect("write session");
    fs::write(destination.join("unrelated.txt"), b"keep").expect("write unrelated");
    let archive = build_zip(&valid_entries());

    let root = archive::extract_portable_archive(&archive, &destination, || false)
        .expect("extract valid archive");

    assert_eq!(root, destination.join("UM2API"));
    assert_eq!(
        fs::read(root.join("UM2API.exe")).unwrap(),
        program_header(2)
    );
    assert_eq!(
        fs::read(root.join("um-gateway.exe")).unwrap(),
        program_header(3)
    );
    assert_eq!(
        fs::read(root.join("ThirdParty.zip")).unwrap(),
        third_party_zip()
    );
    assert_eq!(fs::read(root.join("Readme.txt")).unwrap(), README_BYTES);
    assert_eq!(
        fs::read(root.join("portable.flag")).unwrap(),
        Vec::<u8>::new()
    );
    let mut names: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "Readme.txt",
            "ThirdParty.zip",
            "UM2API.exe",
            "portable.flag",
            "um-gateway.exe"
        ]
    );
    assert_eq!(
        fs::read(destination.join("data/ledger.bin")).unwrap(),
        b"ledger"
    );
    assert_eq!(
        fs::read(destination.join("userdata/session.json")).unwrap(),
        b"session"
    );
    assert_eq!(
        fs::read(destination.join("unrelated.txt")).unwrap(),
        b"keep"
    );
}

fn assert_rejected<F>(entries: &[(&str, Vec<u8>, CompressionMethod)], expected: F)
where
    F: FnOnce(&PortableArchiveError) -> bool,
{
    assert_rejected_archive(&build_zip(entries), expected);
}

fn assert_rejected_archive<F>(archive_bytes: &[u8], expected: F)
where
    F: FnOnce(&PortableArchiveError) -> bool,
{
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    fs::create_dir(destination.join("data")).expect("create data dir");
    fs::create_dir(destination.join("userdata")).expect("create userdata dir");
    fs::write(destination.join("data/ledger.bin"), b"ledger").expect("write ledger");
    fs::write(destination.join("userdata/session.json"), b"session").expect("write session");
    fs::write(destination.join("unrelated.txt"), b"keep").expect("write unrelated");

    let error = archive::extract_portable_archive(archive_bytes, &destination, || false)
        .expect_err("reject invalid archive");

    assert!(expected(&error), "unexpected error: {error:?}");
    assert!(!destination.join("UM2API").exists(), "leftover directory");
    assert_eq!(
        fs::read(destination.join("data/ledger.bin")).unwrap(),
        b"ledger"
    );
    assert_eq!(
        fs::read(destination.join("userdata/session.json")).unwrap(),
        b"session"
    );
    assert_eq!(
        fs::read(destination.join("unrelated.txt")).unwrap(),
        b"keep"
    );
}

#[test]
fn rejects_extra_entry() {
    let mut entries = valid_entries();
    entries.push((
        "UM2API/extra.txt",
        b"extra".to_vec(),
        CompressionMethod::Stored,
    ));
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::UnexpectedEntry(name) if name == "UM2API/extra.txt"),
    );
}

#[test]
fn rejects_missing_entry() {
    let mut entries = valid_entries();
    entries.retain(|(name, _, _)| *name != "UM2API/portable.flag");
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::MissingEntry(name) if name == "UM2API/portable.flag"),
    );
}

#[test]
fn rejects_duplicate_entry() {
    let mut entries = valid_entries();
    entries.push((
        "UM2API/placeholder12",
        Vec::new(),
        CompressionMethod::Stored,
    ));
    let archive = replace_name(
        build_zip(&entries),
        "UM2API/placeholder12",
        "UM2API/portable.flag",
    );
    assert_rejected_archive(&archive, |error| {
        matches!(error, PortableArchiveError::DuplicateEntry)
    });
}

#[test]
fn rejects_case_alias() {
    let mut entries = valid_entries();
    entries.push((
        "UM2API/PORTABLE.FLAG",
        Vec::new(),
        CompressionMethod::Stored,
    ));
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::CaseAlias(name) if name == "UM2API/PORTABLE.FLAG"),
    );
}

#[test]
fn rejects_case_variant() {
    let mut entries = valid_entries();
    entries[0].0 = "um2api/UM2API.exe";
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::CaseVariant(name) if name == "um2api/UM2API.exe"),
    );
}

#[test]
fn rejects_alternate_data_stream() {
    let mut entries = valid_entries();
    entries[4].0 = "UM2API/portable.flag:stream";
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::UnsafeName(name) if name == "UM2API/portable.flag:stream"),
    );
}

#[test]
fn rejects_device_names() {
    for name in ["UM2API/CON", "UM2API/portable.flag/NUL", "UM2API/COM1.txt"] {
        let mut entries = valid_entries();
        entries[4].0 = name;
        assert_rejected(
            &entries,
            |error| matches!(error, PortableArchiveError::UnsafeName(rejected) if rejected == name),
        );
    }
}

#[test]
fn rejects_backslash() {
    let mut entries = valid_entries();
    entries[0].0 = "UM2API\\UM2API.exe";
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::UnsafeName(name) if name == "UM2API\\UM2API.exe"),
    );
}

#[test]
fn rejects_absolute_and_traversal_names() {
    for name in [
        "/UM2API/UM2API.exe",
        "../UM2API/UM2API.exe",
        "UM2API/../UM2API/UM2API.exe",
        "C:/UM2API/UM2API.exe",
        "UM2API/./UM2API.exe",
    ] {
        let mut entries = valid_entries();
        entries[0].0 = name;
        assert_rejected(
            &entries,
            |error| matches!(error, PortableArchiveError::UnsafeName(rejected) if rejected == name),
        );
    }
}

#[test]
fn rejects_encrypted_entry() {
    let mut archive_bytes = build_zip(&valid_entries());
    let local = local_offset(&archive_bytes, "UM2API/portable.flag") + 6;
    let flags = u16::from_le_bytes([archive_bytes[local], archive_bytes[local + 1]]);
    patch_entry_u16(
        &mut archive_bytes,
        "UM2API/portable.flag",
        6,
        8,
        flags | 0x0001,
    );
    assert_rejected_archive(
        &archive_bytes,
        |error| matches!(error, PortableArchiveError::EncryptedEntry(name) if name == "UM2API/portable.flag"),
    );
}

#[test]
fn rejects_unsupported_compression_method() {
    let mut archive_bytes = build_zip(&valid_entries());
    patch_entry_u16(&mut archive_bytes, "UM2API/portable.flag", 8, 10, 12);
    assert_rejected_archive(
        &archive_bytes,
        |error| matches!(error, PortableArchiveError::UnsupportedCompression { name, .. } if name == "UM2API/portable.flag"),
    );
}

#[test]
fn rejects_directory_disguised_as_file() {
    let mut entries = valid_entries();
    entries[4].0 = "UM2API/portable.flag/";
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::EntryTypeRejected(name) if name == "UM2API/portable.flag/"),
    );
}

#[test]
fn rejects_symlink_entry() {
    let mut buffer = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buffer);
        for (name, data, method) in valid_entries() {
            if name == "UM2API/portable.flag" {
                writer
                    .start_file(
                        "UM2API/placeholder12",
                        SimpleFileOptions::default()
                            .compression_method(CompressionMethod::Stored)
                            .external_attributes(0o120777 << 16)
                            .system(System::Unix),
                    )
                    .expect("start symlink entry");
                writer
                    .write_all(b"UM2API.exe")
                    .expect("write symlink target");
            } else {
                writer
                    .start_file(
                        name,
                        SimpleFileOptions::default().compression_method(method),
                    )
                    .expect("start entry");
                writer.write_all(&data).expect("write entry");
            }
        }
        writer.finish().expect("finish archive");
    }
    let archive_bytes = replace_name(
        buffer.into_inner(),
        "UM2API/placeholder12",
        "UM2API/portable.flag",
    );
    assert_rejected_archive(
        &archive_bytes,
        |error| matches!(error, PortableArchiveError::EntryTypeRejected(name) if name == "UM2API/portable.flag"),
    );
}

#[test]
fn rejects_non_pe_program() {
    let mut entries = valid_entries();
    entries[0].1 = b"not a windows program".to_vec();
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::InvalidProgram(name) if name == "UM2API/UM2API.exe"),
    );
}

#[test]
fn rejects_program_with_wrong_subsystem() {
    let mut entries = valid_entries();
    entries[1].1 = program_header(2);
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::InvalidProgram(name) if name == "UM2API/um-gateway.exe"),
    );
}

#[test]
fn rejects_invalid_third_party_archive() {
    let mut entries = valid_entries();
    entries[2].1 = b"not a zip archive".to_vec();
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::InvalidArchive(reason) if reason.contains("ThirdParty.zip")),
    );
}

#[test]
fn rejects_empty_critical_files() {
    for index in 0..4 {
        let mut entries = valid_entries();
        entries[index].1 = Vec::new();
        assert_rejected(
            &entries,
            |error| matches!(error, PortableArchiveError::EmptyEntry(name) if name.ends_with(entries[index].0)),
        );
    }
}

#[test]
fn rejects_non_empty_marker() {
    let mut entries = valid_entries();
    entries[4].1 = b"x".to_vec();
    assert_rejected(
        &entries,
        |error| matches!(error, PortableArchiveError::NonEmptyMarker(name) if name == "UM2API/portable.flag"),
    );
}

#[test]
fn rejects_checksum_mismatch() {
    let mut archive_bytes = build_zip(&valid_entries());
    patch_entry_u32(&mut archive_bytes, "UM2API/Readme.txt", 14, 16, 0xDEAD_BEEF);
    assert_rejected_archive(
        &archive_bytes,
        |error| matches!(error, PortableArchiveError::ChecksumMismatch(name) if name == "UM2API/Readme.txt"),
    );
}

#[test]
fn rejects_truncated_archive() {
    let archive_bytes = build_zip(&valid_entries());
    let truncated = &archive_bytes[..archive_bytes.len() / 2];
    assert_rejected_archive(truncated, |error| {
        matches!(error, PortableArchiveError::InvalidArchive(_))
    });
}

#[test]
fn rejects_truncated_entry_stream() {
    let mut archive_bytes = build_zip(&valid_entries());
    let local = local_offset(&archive_bytes, "UM2API/Readme.txt");
    let compressed = u32::from_le_bytes([
        archive_bytes[local + 18],
        archive_bytes[local + 19],
        archive_bytes[local + 20],
        archive_bytes[local + 21],
    ]);
    assert!(compressed > 1, "readme must be deflated");
    patch_entry_u32(
        &mut archive_bytes,
        "UM2API/Readme.txt",
        18,
        20,
        compressed - 1,
    );
    assert_rejected_archive(
        &archive_bytes,
        |error| matches!(error, PortableArchiveError::TruncatedEntry(name) if name == "UM2API/Readme.txt"),
    );
}

#[test]
fn rejects_entry_larger_than_limit() {
    let mut archive_bytes = build_zip(&valid_entries());
    patch_entry_u32(
        &mut archive_bytes,
        "UM2API/Readme.txt",
        22,
        24,
        archive::MAX_PORTABLE_ARCHIVE_BYTES as u32 + 1,
    );
    assert_rejected_archive(
        &archive_bytes,
        |error| matches!(error, PortableArchiveError::EntryTooLarge { name, .. } if name == "UM2API/Readme.txt"),
    );
}

#[test]
fn rejects_total_extracted_size_larger_than_limit() {
    let mut archive_bytes = build_zip(&valid_entries());
    for name in ["UM2API/UM2API.exe", "UM2API/um-gateway.exe"] {
        patch_entry_u32(&mut archive_bytes, name, 22, 24, 300_000_000);
    }
    assert_rejected_archive(&archive_bytes, |error| {
        matches!(error, PortableArchiveError::ExtractedTooLarge { .. })
    });
}

fn create_reparse_point(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return;
        }
        let output = std::process::Command::new("cmd")
            .args([
                "/C",
                &format!("mklink /J \"{}\" \"{}\"", link.display(), target.display()),
            ])
            .output()
            .expect("run mklink");
        assert!(output.status.success(), "create junction: {output:?}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).expect("create symlink");
    }
}

#[test]
fn rejects_missing_destination() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("missing");
    let archive_bytes = build_zip(&valid_entries());
    let error = archive::extract_portable_archive(&archive_bytes, &destination, || false)
        .expect_err("reject missing destination");
    assert!(matches!(error, PortableArchiveError::InvalidDestination(_)));
    assert!(!destination.exists());
}

#[test]
fn rejects_non_directory_destination() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("file");
    fs::write(&destination, b"not a directory").expect("write file");
    let archive_bytes = build_zip(&valid_entries());
    let error = archive::extract_portable_archive(&archive_bytes, &destination, || false)
        .expect_err("reject file destination");
    assert!(matches!(error, PortableArchiveError::InvalidDestination(_)));
    assert_eq!(fs::read(&destination).unwrap(), b"not a directory");
}

#[test]
fn rejects_existing_target_directory() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    fs::create_dir(destination.join("UM2API")).expect("create existing target");
    fs::write(destination.join("UM2API/keep.txt"), b"keep").expect("write existing content");
    let archive_bytes = build_zip(&valid_entries());

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || false)
        .expect_err("reject existing target");

    assert!(matches!(error, PortableArchiveError::ExistingTarget(name) if name == "UM2API"));
    assert_eq!(
        fs::read(destination.join("UM2API/keep.txt")).unwrap(),
        b"keep"
    );
}

#[test]
fn rejects_reparse_point_target() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).expect("create outside");
    fs::write(outside.join("keep.txt"), b"keep").expect("write outside");
    create_reparse_point(&destination.join("UM2API"), &outside);
    let archive_bytes = build_zip(&valid_entries());

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || false)
        .expect_err("reject reparse point");

    assert!(matches!(error, PortableArchiveError::ReparsePoint(name) if name == "UM2API"));
    assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
    let mut names: Vec<_> = fs::read_dir(&outside)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["keep.txt"]);
}

#[test]
fn removes_created_files_on_failure_and_keeps_user_data() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    fs::create_dir(destination.join("data")).expect("create data dir");
    fs::create_dir(destination.join("userdata")).expect("create userdata dir");
    fs::write(destination.join("data/ledger.bin"), b"ledger").expect("write ledger");
    fs::write(destination.join("userdata/session.json"), b"session").expect("write session");
    fs::write(destination.join("unrelated.txt"), b"keep").expect("write unrelated");
    let mut archive_bytes = build_zip(&valid_entries());
    patch_entry_u32(&mut archive_bytes, "UM2API/Readme.txt", 14, 16, 0xDEAD_BEEF);

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || false)
        .expect_err("reject checksum mismatch");

    assert!(matches!(error, PortableArchiveError::ChecksumMismatch(_)));
    assert!(!destination.join("UM2API").exists());
    assert_eq!(
        fs::read(destination.join("data/ledger.bin")).unwrap(),
        b"ledger"
    );
    assert_eq!(
        fs::read(destination.join("userdata/session.json")).unwrap(),
        b"session"
    );
    assert_eq!(
        fs::read(destination.join("unrelated.txt")).unwrap(),
        b"keep"
    );
}

#[test]
fn removes_partial_files_when_cancelled() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    fs::create_dir(destination.join("userdata")).expect("create userdata dir");
    fs::write(destination.join("userdata/session.json"), b"session").expect("write session");
    fs::write(destination.join("unrelated.txt"), b"keep").expect("write unrelated");
    let mut entries = valid_entries();
    entries[3].1 = vec![b'a'; 128 * 1024];
    let archive_bytes = build_zip(&entries);
    let mut calls = 0;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        calls > 4
    })
    .expect_err("cancel extraction");

    assert!(matches!(error, PortableArchiveError::Cancelled));
    assert!(!destination.join("UM2API").exists());
    assert_eq!(
        fs::read(destination.join("userdata/session.json")).unwrap(),
        b"session"
    );
    assert_eq!(
        fs::read(destination.join("unrelated.txt")).unwrap(),
        b"keep"
    );
}

#[test]
fn cancels_before_writing_anything() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    fs::write(destination.join("unrelated.txt"), b"keep").expect("write unrelated");
    let archive_bytes = build_zip(&valid_entries());

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || true)
        .expect_err("cancel before start");

    assert!(matches!(error, PortableArchiveError::Cancelled));
    assert!(!destination.join("UM2API").exists());
    assert_eq!(
        fs::read(destination.join("unrelated.txt")).unwrap(),
        b"keep"
    );
}

#[test]
fn reports_cleanup_failure_when_created_root_contains_foreign_content() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let foreign = root.join("foreign.txt");
    let archive_bytes = archive_with_stored_first_entry();

    let error = archive::extract_portable_archive_with_root_hooks(
        &archive_bytes,
        &destination,
        || false,
        |created| {
            assert!(created.is_dir());
            fs::write(created.join("foreign.txt"), b"foreign content")
                .expect("write foreign content inside created root");
            Err(PortableArchiveError::InvalidDestination(
                "模拟创建后失败".to_owned(),
            ))
        },
        |_| Ok(()),
    )
    .expect_err("post-creation failure must be reported");

    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, ref reason }
                if matches!(cause.as_ref(), PortableArchiveError::InvalidDestination(_))
                    && reason.contains("无法移除解压根目录")
        ),
        "unexpected error: {error:?}"
    );
    assert_eq!(fs::read(&foreign).unwrap(), b"foreign content");
    assert!(root.is_dir(), "foreign content must keep the created root");
}

#[test]
fn removes_verified_root_after_post_open_failure() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let archive_bytes = archive_with_stored_first_entry();

    let error = archive::extract_portable_archive_with_root_hooks(
        &archive_bytes,
        &destination,
        || false,
        |_| Ok(()),
        |_| {
            Err(PortableArchiveError::InvalidDestination(
                "模拟目录打开后失败".to_owned(),
            ))
        },
    )
    .expect_err("post-open failure must be reported");

    assert!(
        matches!(
            error,
            PortableArchiveError::InvalidDestination(ref reason)
                if reason.contains("模拟目录打开后失败")
        ),
        "unexpected error: {error:?}"
    );
    assert!(!root.exists(), "verified created root must be removed");
}

#[test]
fn reports_cleanup_failure_when_root_changes_after_open() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let moved = destination.join("UM2API.created");
    let archive_bytes = archive_with_stored_first_entry();

    let error = archive::extract_portable_archive_with_root_hooks(
        &archive_bytes,
        &destination,
        || false,
        |_| Ok(()),
        |created| {
            fs::rename(created, &moved).expect("move verified created root");
            fs::create_dir(created).expect("create replacement root");
            Ok(())
        },
    )
    .expect_err("changed root after open must fail");

    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::InvalidDestination(_))
        ),
        "unexpected error: {error:?}"
    );
    assert!(root.is_dir(), "replacement root must be preserved");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    assert!(moved.is_dir(), "moved created root must be preserved");
}

#[cfg(windows)]
#[test]
fn created_root_handle_blocks_empty_directory_replacement_before_cancel() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let moved = destination.join("UM2API.created");
    let sentinel = destination.join("keep.txt");
    fs::write(&sentinel, b"keep").expect("write sentinel");
    let archive_bytes = archive_with_stored_first_entry();
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut rename_rejected = false;
    let mut replaced = false;

    let error = archive::extract_portable_archive_with_root_hooks(
        &archive_bytes,
        &destination,
        || cancelled.load(Ordering::SeqCst),
        |created| {
            assert!(created.is_dir(), "atomic create must create a directory");
            assert!(
                fs::remove_dir(created).is_err(),
                "atomic root handle must block removing the created directory"
            );
            rename_rejected = fs::rename(created, &moved).is_err();
            if !rename_rejected {
                fs::create_dir(created).expect("create same-name replacement directory");
                replaced = true;
            }
            cancelled.store(true, Ordering::SeqCst);
            Ok(())
        },
        |_| Ok(()),
    )
    .expect_err("cancel after root creation");

    assert!(
        rename_rejected,
        "atomic root handle must block moving the created directory"
    );
    assert!(!replaced, "no replacement directory should be created");
    assert!(matches!(error, PortableArchiveError::Cancelled));
    assert!(
        !root.exists(),
        "created root must be removed by verified handle"
    );
    assert!(!moved.exists(), "no other directory may remain");
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
}

fn archive_with_stored_first_entry() -> Vec<u8> {
    let mut entries = valid_entries();
    entries[0].2 = CompressionMethod::Stored;
    build_zip(&entries)
}

fn archive_with_large_stored_readme() -> Vec<u8> {
    let mut entries = valid_entries();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut readme = Vec::with_capacity(64 * 1024);
    for _ in 0..64 * 1024 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        readme.push((state >> 24) as u8);
    }
    entries[3] = ("UM2API/Readme.txt", readme, CompressionMethod::Stored);
    build_zip(&entries)
}

fn all_extracted_files_exist(root: &Path) -> bool {
    archive::PORTABLE_ENTRY_NAMES.iter().all(|name| {
        root.join(
            name.strip_prefix("UM2API/")
                .expect("便携包条目位于固定根目录"),
        )
        .exists()
    })
}

struct VerificationCancellingReader<R> {
    inner: R,
    root: PathBuf,
    cancelled: Arc<AtomicBool>,
    read_after_complete: usize,
    threshold: usize,
}

impl<R: Read> Read for VerificationCancellingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        if all_extracted_files_exist(&self.root) {
            self.read_after_complete += read;
            if self.read_after_complete >= self.threshold {
                self.cancelled.store(true, Ordering::SeqCst);
            }
        }
        Ok(read)
    }
}

impl<R: Seek> Seek for VerificationCancellingReader<R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.inner.seek(position)
    }
}

#[cfg(target_os = "linux")]
struct RootSwappingReader<R> {
    inner: R,
    root: PathBuf,
    moved: PathBuf,
    swapped: Arc<AtomicBool>,
}

#[cfg(target_os = "linux")]
impl<R> RootSwappingReader<R> {
    fn swap_root_if_ready(&self) -> io::Result<()> {
        if !self.swapped.load(Ordering::SeqCst) && self.root.is_dir() {
            fs::rename(&self.root, &self.moved)?;
            fs::create_dir(&self.root)?;
            fs::write(self.root.join("foreign.bin"), b"keep")?;
            self.swapped.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl<R: Read> Read for RootSwappingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.swap_root_if_ready()?;
        self.inner.read(buffer)
    }
}

#[cfg(target_os = "linux")]
impl<R: Seek> Seek for RootSwappingReader<R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.swap_root_if_ready()?;
        self.inner.seek(position)
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_extraction_anchors_output_file_to_verified_root_before_swap() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let moved = destination.join("UM2API.original");
    let archive_bytes = archive_with_stored_first_entry();
    let swapped = Arc::new(AtomicBool::new(false));
    let reader = RootSwappingReader {
        inner: Cursor::new(archive_bytes.clone()),
        root: root.clone(),
        moved: moved.clone(),
        swapped: Arc::clone(&swapped),
    };

    let error = archive::extract_portable_archive_reader(
        reader,
        archive_bytes.len() as u64,
        &destination,
        || false,
    )
    .expect_err("replacement root must be rejected");

    assert!(swapped.load(Ordering::SeqCst), "root swap hook must run");
    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::InvalidDestination(_))
        ),
        "unexpected error: {error:?}"
    );
    assert_eq!(fs::read(root.join("foreign.bin")).unwrap(), b"keep");
    assert_eq!(
        fs::read_dir(&root).unwrap().count(),
        1,
        "replacement root must not receive extracted file"
    );
    assert!(moved.is_dir(), "original root must remain for inspection");
    assert!(
        moved.join("UM2API.exe").is_file(),
        "output file must be anchored to the verified held root"
    );
}

#[test]
fn cleanup_preserves_replacement_file_and_reports_failure() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let first = root.join("UM2API.exe");
    let second = root.join("um-gateway.exe");
    let backup = root.join("UM2API.exe.created");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 7 {
            assert!(!second.exists(), "second entry must not have started");
            fs::rename(&first, &backup).expect("move completed file");
            fs::write(&first, b"user replacement").expect("create replacement file");
            return true;
        }
        false
    })
    .expect_err("cancel extraction");

    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::Cancelled)
        ),
        "cleanup failure must be distinct from cancellation: {error:?}"
    );
    assert_eq!(fs::read(&first).unwrap(), b"user replacement");
    assert_eq!(fs::read(&backup).unwrap(), program_header(2));
}

#[cfg(windows)]
#[test]
fn windows_cleanup_pins_root_and_file_handles_during_delete() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let first = root.join("UM2API.exe");
    let moved_root = destination.join("UM2API.moved");
    let moved_file = root.join("UM2API.exe.moved");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;
    let mut root_checked = false;
    let mut file_checked = false;

    let error = archive::extract_portable_archive_with_cleanup_hook(
        &archive_bytes,
        &destination,
        || {
            calls += 1;
            calls == 7
        },
        |path| {
            if path == root {
                assert!(
                    fs::rename(&root, &moved_root).is_err(),
                    "cleanup must pin the verified root directory"
                );
                assert!(
                    fs::remove_dir(&root).is_err(),
                    "cleanup must not remove the root directory by path"
                );
                root_checked = true;
            } else if path == first {
                assert!(
                    fs::rename(&first, &moved_file).is_err(),
                    "cleanup must pin the verified file handle"
                );
                assert!(
                    fs::remove_file(&first).is_err(),
                    "cleanup must not remove the file by path"
                );
                file_checked = true;
            }
        },
    )
    .expect_err("cancel extraction");

    assert!(matches!(error, PortableArchiveError::Cancelled));
    assert!(root_checked, "cleanup root hook must run");
    assert!(file_checked, "cleanup file hook must run");
    assert!(!root.exists());
    assert!(!moved_root.exists());
    assert!(!moved_file.exists());
}

#[test]
fn cleanup_preserves_hard_link_replacement_and_reports_failure() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let outside = temp.path().join("user-owned.bin");
    fs::write(&outside, b"user hard link target").expect("write user file");
    let root = destination.join("UM2API");
    let first = root.join("UM2API.exe");
    let backup = root.join("UM2API.exe.created");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 7 {
            fs::rename(&first, &backup).expect("move completed file");
            fs::hard_link(&outside, &first).expect("replace with hard link");
            return true;
        }
        false
    })
    .expect_err("cancel extraction");

    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::Cancelled)
        ),
        "cleanup failure must be distinct from cancellation: {error:?}"
    );
    assert_eq!(fs::read(&first).unwrap(), b"user hard link target");
    assert_eq!(fs::read(&outside).unwrap(), b"user hard link target");
    assert_eq!(fs::read(&backup).unwrap(), program_header(2));
}

#[test]
fn cleanup_preserves_replacement_empty_root_and_reports_failure() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let moved = destination.join("UM2API.created");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 7 {
            fs::rename(&root, &moved).expect("move created root");
            fs::create_dir(&root).expect("create replacement root");
            return true;
        }
        false
    })
    .expect_err("cancel extraction");

    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::Cancelled)
        ),
        "cleanup failure must be distinct from cancellation: {error:?}"
    );
    assert!(root.is_dir(), "replacement empty directory must remain");
    assert_eq!(
        fs::read_dir(&root).unwrap().count(),
        0,
        "replacement directory must not be modified"
    );
    assert_eq!(
        fs::read(moved.join("UM2API.exe")).unwrap(),
        program_header(2)
    );
}

#[test]
fn cleanup_refuses_changed_parent_chain() {
    let temp = tempfile::tempdir().expect("temp dir");
    let base = temp.path().join("base");
    let destination = base.join("fresh");
    fs::create_dir(&base).expect("create base");
    fs::create_dir(&destination).expect("create destination");
    let moved_base = temp.path().join("base.created");
    let moved_destination = moved_base.join("fresh");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 7 {
            fs::rename(&base, &moved_base).expect("move parent chain");
            create_reparse_point(&base, &moved_base);
            return true;
        }
        false
    })
    .expect_err("cancel extraction");

    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::Cancelled)
        ),
        "cleanup failure must be distinct from cancellation: {error:?}"
    );
    assert_eq!(
        fs::read(moved_destination.join("UM2API/UM2API.exe")).unwrap(),
        program_header(2)
    );
    assert!(fs::symlink_metadata(&base).is_ok());
}

#[test]
fn rejects_destination_chain_swap_before_root_creation() {
    let temp = tempfile::tempdir().expect("temp dir");
    let base = temp.path().join("base");
    let destination = base.join("fresh");
    let moved_base = temp.path().join("base.created");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&destination).expect("create destination");
    fs::create_dir_all(outside.join("fresh")).expect("create outside destination");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 2 {
            fs::rename(&base, &moved_base).expect("move parent chain");
            create_reparse_point(&base, &outside);
        }
        false
    })
    .expect_err("reject changed destination chain before creating root");

    assert!(matches!(error, PortableArchiveError::InvalidDestination(_)));
    assert!(!outside.join("fresh/UM2API").exists());
    assert!(!moved_base.join("fresh/UM2API").exists());
}

#[test]
fn rejects_destination_chain_swap_during_extraction() {
    let temp = tempfile::tempdir().expect("temp dir");
    let base = temp.path().join("base");
    let destination = base.join("fresh");
    let moved_base = temp.path().join("base.created");
    fs::create_dir_all(&destination).expect("create destination");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 7 {
            fs::rename(&base, &moved_base).expect("move parent chain");
            create_reparse_point(&base, &moved_base);
        }
        false
    })
    .expect_err("reject changed destination chain during extraction");

    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::InvalidDestination(_))
        ),
        "unexpected error: {error:?}"
    );
    let moved_root = moved_base.join("fresh/UM2API");
    assert_eq!(
        fs::read(moved_root.join("UM2API.exe")).unwrap(),
        program_header(2)
    );
    assert!(!moved_root.join("um-gateway.exe").exists());
}

#[test]
fn rejects_destination_chain_swap_after_last_entry_written() {
    let temp = tempfile::tempdir().expect("temp dir");
    let base = temp.path().join("base");
    let destination = base.join("fresh");
    let moved_base = temp.path().join("base.created");
    fs::create_dir_all(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let archive_bytes = archive_with_stored_first_entry();
    let mut swapped = false;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        if !swapped && root.join("portable.flag").exists() && fs::rename(&base, &moved_base).is_ok()
        {
            create_reparse_point(&base, &moved_base);
            swapped = true;
        }
        false
    })
    .expect_err("reject changed destination chain after last entry");

    assert!(swapped);
    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::InvalidDestination(_))
        ),
        "unexpected error: {error:?}"
    );
    assert!(moved_base.join("fresh/UM2API/portable.flag").exists());
}

#[test]
fn extracts_portable_archive_from_open_file() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let source_path = temp.path().join("portable.zip");
    fs::write(&source_path, build_zip(&valid_entries())).expect("write archive");
    let source = fs::File::open(&source_path).expect("open archive");

    let root = archive::extract_portable_archive_from_file(&source, &destination, || false)
        .expect("extract from open file");

    assert_eq!(root, destination.join("UM2API"));
    assert_eq!(
        fs::read(root.join("UM2API.exe")).unwrap(),
        program_header(2)
    );
    assert_eq!(
        fs::read(root.join("um-gateway.exe")).unwrap(),
        program_header(3)
    );
    assert_eq!(
        fs::read(root.join("ThirdParty.zip")).unwrap(),
        third_party_zip()
    );
    assert_eq!(fs::read(root.join("Readme.txt")).unwrap(), README_BYTES);
    assert!(fs::read(root.join("portable.flag")).unwrap().is_empty());
}

#[test]
fn reader_entry_rejects_changed_revalidated_length() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let archive_bytes = build_zip(&valid_entries());
    let expected_len = archive_bytes.len() as u64 - 1;

    let error = archive::extract_portable_archive_reader(
        Cursor::new(&archive_bytes),
        expected_len,
        &destination,
        || false,
    )
    .expect_err("reject changed length");

    assert!(matches!(error, PortableArchiveError::InvalidArchive(_)));
    assert!(!destination.join("UM2API").exists());
}

#[test]
fn reader_entry_rejects_oversized_length_without_buffering() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");

    let error = archive::extract_portable_archive_reader(
        Cursor::new(b"tiny synthetic source"),
        archive::MAX_PORTABLE_ARCHIVE_BYTES + 1,
        &destination,
        || false,
    )
    .expect_err("reject oversized declared length");

    assert!(matches!(
        error,
        PortableArchiveError::ArchiveTooLarge { actual, .. }
            if actual == archive::MAX_PORTABLE_ARCHIVE_BYTES + 1
    ));
    assert!(!destination.join("UM2API").exists());
}

#[test]
fn rejects_replaced_file_before_normal_return() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let first = root.join("UM2API.exe");
    let backup = root.join("UM2API.exe.created");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 7 {
            assert!(
                !root.join("um-gateway.exe").exists(),
                "second entry must not have started"
            );
            fs::rename(&first, &backup).expect("move completed file");
            fs::write(&first, program_header(2)).expect("write replacement file");
        }
        false
    })
    .expect_err("reject replaced written file before returning");

    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::Io(_))
        ),
        "unexpected error: {error:?}"
    );
    assert_eq!(fs::read(&first).unwrap(), program_header(2));
    assert_eq!(fs::read(&backup).unwrap(), program_header(2));
}

#[test]
fn rejects_modified_file_content_before_normal_return() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let first = root.join("UM2API.exe");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;
    let mut modified = false;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 7 {
            assert!(
                !root.join("um-gateway.exe").exists(),
                "second entry must not have started"
            );
            let mut bytes = fs::read(&first).expect("read written file");
            let last = bytes.len() - 1;
            bytes[last] ^= 0xFF;
            fs::write(&first, &bytes).expect("modify written file in place");
            modified = true;
        }
        false
    })
    .expect_err("reject modified written file before returning");

    assert!(modified);
    assert!(
        matches!(
            error,
            PortableArchiveError::ChecksumMismatch(ref name) if name == "UM2API/UM2API.exe"
        ),
        "unexpected error: {error:?}"
    );
    assert!(!root.exists(), "created directory must be cleaned up");
}

#[test]
fn cancels_during_final_content_verification_and_cleans_root() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let archive_bytes = archive_with_large_stored_readme();
    let cancelled = Arc::new(AtomicBool::new(false));
    let reader = VerificationCancellingReader {
        inner: Cursor::new(&archive_bytes),
        root: root.clone(),
        cancelled: Arc::clone(&cancelled),
        read_after_complete: 0,
        threshold: 16 * 1024,
    };

    let error = archive::extract_portable_archive_reader(
        reader,
        archive_bytes.len() as u64,
        &destination,
        || cancelled.load(Ordering::SeqCst),
    )
    .expect_err("final content verification must observe cancellation");

    assert!(matches!(error, PortableArchiveError::Cancelled));
    assert!(cancelled.load(Ordering::SeqCst));
    assert!(!root.exists(), "created directory must be cleaned up");
}

#[test]
fn rejects_hard_linked_file_before_normal_return() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let first = root.join("UM2API.exe");
    let outside = temp.path().join("user-hardlink.bin");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;
    let mut linked = false;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 7 {
            fs::hard_link(&first, &outside).expect("create hard link to written file");
            linked = true;
        }
        false
    })
    .expect_err("reject hard linked written file before returning");

    assert!(linked);
    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, ref reason }
                if matches!(cause.as_ref(), PortableArchiveError::Io(error) if error.to_string().contains("链接数"))
                    && reason.contains("硬链接")
        ),
        "unexpected error: {error:?}"
    );
    assert!(
        root.exists(),
        "hard-linked file and its root must be preserved"
    );
    assert_eq!(fs::read(&first).unwrap(), program_header(2));
    assert_eq!(fs::read(&outside).unwrap(), program_header(2));
}

#[test]
fn rejects_reparse_point_file_before_normal_return() {
    let temp = tempfile::tempdir().expect("temp dir");
    let destination = temp.path().join("fresh");
    fs::create_dir(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let first = root.join("UM2API.exe");
    let backup = root.join("UM2API.exe.created");
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).expect("create outside");
    fs::write(outside.join("UM2API.exe"), program_header(2)).expect("write outside file");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;

    let error = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 7 {
            fs::rename(&first, &backup).expect("move completed file");
            create_reparse_point(&first, &outside);
        }
        false
    })
    .expect_err("reject reparse point written file before returning");

    assert!(
        matches!(
            error,
            PortableArchiveError::CleanupFailed { ref cause, .. }
                if matches!(cause.as_ref(), PortableArchiveError::ReparsePoint(name) if name == "UM2API/UM2API.exe")
        ),
        "unexpected error: {error:?}"
    );
    assert_eq!(fs::read(&backup).unwrap(), program_header(2));
    assert_eq!(
        fs::read(outside.join("UM2API.exe")).unwrap(),
        program_header(2)
    );
    assert!(fs::symlink_metadata(&first).is_ok());
}

#[cfg(windows)]
fn can_open_directory_for_delete(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    fs::OpenOptions::new()
        .access_mode(DELETE.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .is_ok()
}

#[cfg(windows)]
#[test]
fn windows_directory_guard_blocks_replacement_during_write() {
    let temp = tempfile::tempdir().expect("temp dir");
    let base = temp.path().join("base");
    let destination = base.join("fresh");
    fs::create_dir_all(&destination).expect("create destination");
    let root = destination.join("UM2API");
    let moved_root = destination.join("UM2API.moved");
    let moved_destination = base.join("fresh.moved");
    let moved_base = temp.path().join("base.moved");
    let archive_bytes = archive_with_stored_first_entry();
    let mut calls = 0;
    let mut checked = false;

    let root_path = archive::extract_portable_archive(&archive_bytes, &destination, || {
        calls += 1;
        if calls == 4 {
            assert!(root.exists(), "root must exist during first entry write");
            assert!(
                !can_open_directory_for_delete(&root),
                "root must deny DELETE sharing during write"
            );
            assert!(
                !can_open_directory_for_delete(&destination),
                "destination must deny DELETE sharing during write"
            );
            assert!(
                !can_open_directory_for_delete(&base),
                "parent directory must deny DELETE sharing during write"
            );
            assert!(
                fs::rename(&root, &moved_root).is_err(),
                "root must be pinned during write"
            );
            assert!(
                fs::rename(&destination, &moved_destination).is_err(),
                "destination must be pinned during write"
            );
            assert!(
                fs::rename(&base, &moved_base).is_err(),
                "parent directory must be pinned during write"
            );
            checked = true;
        }
        false
    })
    .expect("extract while directory guard blocks replacement");

    assert!(checked, "fault injection callback must run");
    assert_eq!(root_path, root);
    assert_eq!(
        fs::read(root.join("UM2API.exe")).unwrap(),
        program_header(2)
    );
}
