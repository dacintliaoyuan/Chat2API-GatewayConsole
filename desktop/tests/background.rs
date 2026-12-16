//! Local wallpaper reads never need an account, a gateway or a network request.
use gpui_kit::{size, DevicePixels};
use std::fs;
use std::path::{Path, PathBuf};
use um_desktop::app::theme::backdrop;

fn sample_wallpaper(path: &Path) {
    image::RgbImage::from_pixel(3, 2, image::Rgb([220, 30, 11]))
        .save(path)
        .unwrap();
}

#[test]
fn a_local_wallpaper_decodes_for_gpui_without_rewriting_the_file() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["示例.png", "示例.jpg", "示例.webp"] {
        let path = temp.path().join(name);
        sample_wallpaper(&path);
        let before = fs::read(&path).unwrap();
        let picture = backdrop::read(&path).unwrap();
        assert_eq!(picture.size(0), size(DevicePixels(3), DevicePixels(2)));
        if name.ends_with(".png") {
            assert_eq!(&picture.as_bytes(0).unwrap()[..4], &[11, 30, 220, 255]);
        }
        assert_eq!(fs::read(path).unwrap(), before);
    }
}

fn rejected(path: &Path) -> String {
    let Err(message) = backdrop::read(path) else {
        panic!("unexpectedly accepted a bad image")
    };
    assert!(!message.contains("PRIVATE"));
    assert!(!message.is_empty());
    message
}

#[test]
fn missing_invalid_and_too_large_wallpapers_have_distinct_recoverable_errors() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("PRIVATE.png");
    let missing = rejected(&path);
    assert!(missing.contains("找不到"));
    fs::write(&path, b"not a picture").unwrap();
    let invalid = rejected(&path);
    assert!(invalid.contains("损坏"));
    assert_ne!(invalid, missing);
    fs::File::create(&path)
        .unwrap()
        .set_len(33 * 1024 * 1024)
        .unwrap();
    let large = rejected(&path);
    assert!(large.contains("32 MB"));
    assert_ne!(large, invalid);
    assert_ne!(large, missing);
    let folder = rejected(temp.path());
    assert!(folder.contains("链接"));
    assert_ne!(folder, missing);
    assert_ne!(
        rejected(Path::new("https://example.invalid/PRIVATE.png")),
        missing
    );
    assert_ne!(rejected(Path::new("PRIVATE.png")), missing);
}

#[cfg(windows)]
fn make_junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("start mklink");
    assert!(status.success(), "mklink /J should create a local junction");
}

#[cfg(windows)]
#[test]
fn a_parent_directory_junction_is_rejected_without_reading_its_target() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("PRIVATE-target");
    fs::create_dir(&target).unwrap();
    sample_wallpaper(&target.join("PRIVATE.png"));
    let junction = temp.path().join("PRIVATE-junction");
    make_junction(&junction, &target);

    let message = rejected(&junction.join("PRIVATE.png"));
    assert!(message.contains("链接") || message.contains("文件夹"));
    assert!(!message.contains("PRIVATE-target"));
}

#[cfg(windows)]
#[test]
fn a_nested_parent_directory_junction_is_rejected_without_reading_its_target() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("PRIVATE-target");
    fs::create_dir_all(target.join("nested")).unwrap();
    sample_wallpaper(&target.join("nested").join("PRIVATE.png"));
    let junction = temp.path().join("PRIVATE-junction");
    make_junction(&junction, &target);

    let message = rejected(&junction.join("nested").join("PRIVATE.png"));
    assert!(message.contains("链接") || message.contains("文件夹"));
    assert!(!message.contains("PRIVATE-target"));
}

#[cfg(windows)]
#[test]
fn a_final_directory_junction_is_rejected_without_reading_its_target() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("PRIVATE-target");
    fs::create_dir(&target).unwrap();
    sample_wallpaper(&target.join("PRIVATE.png"));
    let junction = temp.path().join("PRIVATE-link.png");
    make_junction(&junction, &target);

    let message = rejected(&junction);
    assert!(message.contains("链接") || message.contains("文件夹"));
    assert!(!message.contains("PRIVATE-target"));
}

#[cfg(unix)]
#[test]
fn parent_directory_symlinks_are_rejected_without_reading_their_target() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("PRIVATE-target");
    fs::create_dir_all(target.join("nested")).unwrap();
    sample_wallpaper(&target.join("nested").join("PRIVATE.png"));
    let link = temp.path().join("PRIVATE-link");
    symlink(&target, &link).unwrap();

    let message = rejected(&link.join("nested").join("PRIVATE.png"));
    assert!(message.contains("链接"));
    assert!(!message.contains("PRIVATE-target"));
}

#[cfg(unix)]
#[test]
fn final_file_symlinks_are_rejected_without_reading_their_target() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("PRIVATE-target.png");
    sample_wallpaper(&target);
    let link = temp.path().join("PRIVATE-link.png");
    symlink(&target, &link).unwrap();

    let message = rejected(&link);
    assert!(message.contains("链接"));
    assert!(!message.contains("PRIVATE-target"));
}

#[cfg(any(windows, unix))]
#[test]
fn final_hard_links_are_rejected_without_reading_their_target() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("PRIVATE-target.png");
    sample_wallpaper(&target);
    let link = temp.path().join("PRIVATE-link.png");
    fs::hard_link(&target, &link).unwrap();

    let message = rejected(&link);
    assert!(message.contains("链接"));
    assert!(!message.contains("PRIVATE-target"));
}

#[cfg(windows)]
#[test]
fn non_normal_windows_components_are_rejected_without_opening_aliases() {
    let temp = tempfile::tempdir().unwrap();
    sample_wallpaper(&temp.path().join("PRIVATE.png"));

    for name in ["PRIVATE.png.", "PRIVATE.png ", "PRIVATE.png::$DATA", "NUL"] {
        let message = rejected(&temp.path().join(name));
        assert!(message.contains("本机"));
        assert!(!message.contains("PRIVATE"));
    }
}

#[test]
fn device_unc_and_non_normal_paths_are_rejected_without_leaking_the_path() {
    let paths = vec![
        PathBuf::from(r"\\?\C:\PRIVATE.png"),
        PathBuf::from(r"\\.\PRIVATE-device"),
        PathBuf::from(r"\\server\share\PRIVATE.png"),
        PathBuf::from(r"\\?\UNC\server\share\PRIVATE.png"),
        PathBuf::from(r"C:PRIVATE.png"),
        PathBuf::from(r"\PRIVATE.png"),
    ];

    for path in paths {
        let message = rejected(&path);
        assert!(!message.contains("PRIVATE"));
        assert!(!message.contains("server"));
    }
}

#[test]
fn the_decoder_refuses_extreme_dimensions_even_for_small_encoded_files() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("PRIVATE.png");
    image::RgbImage::new(20000, 2).save(&path).unwrap();
    assert!(rejected(&path).contains("尺寸"));
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn png_header(width: u32, height: u32, bit_depth: u8, color_type: u8) -> Vec<u8> {
    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = Vec::with_capacity(data.len() + 12);
        chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&crc32(&chunk[4..]).to_be_bytes());
        chunk
    }

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[bit_depth, color_type, 0, 0, 0]);

    let mut bytes = Vec::from(b"\x89PNG\r\n\x1a\n".as_slice());
    bytes.extend_from_slice(&chunk(b"IHDR", &ihdr));
    bytes.extend_from_slice(&chunk(
        b"IDAT",
        &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
    ));
    bytes.extend_from_slice(&chunk(b"IEND", &[]));
    bytes
}

#[test]
fn the_decoder_refuses_the_pixel_cap_before_decoding_pixels() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("PRIVATE.png");
    fs::write(&path, png_header(6001, 6000, 8, 2)).unwrap();

    let message = rejected(&path);
    assert!(message.contains("尺寸"));
    assert!(message.contains("解码内存"));
    assert!(message.contains("3600 万"));
    assert!(message.contains("16384"));
}

#[test]
fn image_budget_includes_the_second_buffer_for_high_precision_pixels() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("PRIVATE.png");
    // A header is enough. Refuse before asking the decoder for the pixels.
    fs::write(&path, png_header(5800, 5800, 16, 6)).unwrap();
    assert!(rejected(&path).contains("解码内存"));
}

#[test]
fn a_static_webp_must_fit_its_declared_container_and_chunks() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("PRIVATE.webp");
    sample_wallpaper(&path);
    let valid = fs::read(&path).unwrap();
    assert!(backdrop::read(&path).is_ok());
    // A valid first frame cannot turn a truncated container into a success.
    let mut short = valid.clone();
    let original = u32::from_le_bytes(short[4..8].try_into().unwrap());
    short[4..8].copy_from_slice(&(original + 8).to_le_bytes());
    fs::write(&path, &short).unwrap();
    assert!(rejected(&path).contains("损坏"));
    let mut incomplete = short;
    incomplete.extend_from_slice(b"EXIF");
    incomplete.extend_from_slice(&16u32.to_le_bytes());
    fs::write(&path, incomplete).unwrap();
    assert!(rejected(&path).contains("损坏"));
    fs::write(&path, valid).unwrap();
    assert!(backdrop::read(&path).is_ok());
}
