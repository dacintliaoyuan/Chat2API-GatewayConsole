//! Decode one local, static wallpaper on a background executor. This path is
//! separate from the HTTP/asset image resolver and never writes to the source.
use std::fs::File;
use std::io::{self, Cursor, Read};
use std::path::Path;
use std::sync::Arc;

use gpui_kit::RenderImage;
use image::{DynamicImage, Frame, ImageDecoder as _, ImageFormat, ImageReader, Limits};

const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_EDGE: u32 = 16_384;
const MAX_PIXELS: u64 = 36_000_000;
// Budget for the encoded file and the two largest image buffers.
const MAX_DECODE_BYTES: u64 = 320 * 1024 * 1024;
const SIZE_ERROR: &str =
    "图片尺寸或解码内存超出限制，请选择不超过 3600 万像素、单边不超过 16384 像素的图片。";
const DECODE_ERROR: &str = "图片损坏或格式不受支持，请选择 PNG、JPEG 或 WebP 文件。";
const FILE_ERROR: &str = "图片超过 32 MB，请选择更小的文件。";
const LOCAL_ERROR: &str = "请选择本机上的图片文件。";
const LINK_ERROR: &str = "请选择图片文件，不能使用文件夹或链接。";
const READ_ERROR: &str = "图片读取失败，请重试或换一张图片。";

struct LocalFile {
    _handles: Vec<File>,
    file: File,
    len: u64,
}

fn file_error(error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "找不到这张图片，请重新选择。".into(),
        io::ErrorKind::PermissionDenied => "无法访问这张图片，请检查读取权限。".into(),
        _ => READ_ERROR.into(),
    }
}

fn decode_error(error: image::ImageError) -> String {
    match error {
        image::ImageError::Limits(_) => SIZE_ERROR.into(),
        _ => DECODE_ERROR.into(),
    }
}

#[cfg(windows)]
mod windows_file {
    // Hold every ancestor directory with OPEN_REPARSE_POINT and read-only
    // sharing until the final handle is checked and the file bytes are read.
    use super::*;

    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FileAttributeTagInfo, GetDriveTypeW, GetFileInformationByHandle,
        GetFileInformationByHandleEx, GetFileType, GetFinalPathNameByHandleW,
        BY_HANDLE_FILE_INFORMATION, FILE_ACCESS_RIGHTS, FILE_ATTRIBUTE_DEVICE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_READ_DATA, FILE_SHARE_READ, FILE_TYPE_DISK, OPEN_EXISTING, VOLUME_NAME_DOS,
    };
    use windows::Win32::System::WindowsProgramming::{
        DRIVE_CDROM, DRIVE_FIXED, DRIVE_NO_ROOT_DIR, DRIVE_RAMDISK, DRIVE_REMOTE, DRIVE_REMOVABLE,
        DRIVE_UNKNOWN,
    };

    struct HandleInfo {
        attributes: u32,
        volume_serial: u32,
        file_id: u64,
        len: u64,
        links: u32,
    }

    fn eq_ascii(wide: &[u16], ascii: &[u8]) -> bool {
        wide.len() == ascii.len()
            && wide
                .iter()
                .zip(ascii)
                .all(|(&ch, &expected)| ch < 0x80 && (ch as u8).eq_ignore_ascii_case(&expected))
    }

    fn is_reserved_device_name(part: &[u16]) -> bool {
        let mut stem_end = part
            .iter()
            .position(|&ch| ch == b'.' as u16)
            .unwrap_or(part.len());
        while stem_end > 0
            && matches!(part[stem_end - 1], ch if ch == b' ' as u16 || ch == b'.' as u16)
        {
            stem_end -= 1;
        }
        let stem = &part[..stem_end];
        if eq_ascii(stem, b"CON")
            || eq_ascii(stem, b"PRN")
            || eq_ascii(stem, b"AUX")
            || eq_ascii(stem, b"NUL")
            || eq_ascii(stem, b"CLOCK$")
            || eq_ascii(stem, b"CONIN$")
            || eq_ascii(stem, b"CONOUT$")
        {
            return true;
        }
        if stem.len() == 4 {
            let (prefix, digit) = stem.split_at(3);
            return (eq_ascii(prefix, b"COM") || eq_ascii(prefix, b"LPT"))
                && matches!(digit[0], 0x31..=0x39 | 0x00B9 | 0x00B2 | 0x00B3);
        }
        false
    }

    fn valid_component(part: &[u16]) -> bool {
        if part.is_empty() {
            return false;
        }
        if matches!(part.last(), Some(&ch) if ch == b'.' as u16 || ch == b' ' as u16) {
            return false;
        }
        if part.iter().any(|&ch| {
            ch == 0
                || ch < 0x20
                || ch == b':' as u16
                || ch == b'<' as u16
                || ch == b'>' as u16
                || ch == b'"' as u16
                || ch == b'|' as u16
                || ch == b'?' as u16
                || ch == b'*' as u16
        }) {
            return false;
        }
        !is_reserved_device_name(part)
    }

    // Accept only a drive-letter absolute path with ordinary components. Reject
    // UNC/verbatim/device prefixes, drive-relative paths, ADS, and device names.
    fn parse_local_path(path: &Path) -> Option<(u8, Vec<Vec<u16>>)> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.len() < 4 || wide.contains(&0) {
            return None;
        }
        let drive = u8::try_from(wide[0]).ok()?;
        if !drive.is_ascii_alphabetic()
            || wide[1] != b':' as u16
            || (wide[2] != b'\\' as u16 && wide[2] != b'/' as u16)
        {
            return None;
        }
        let drive = drive.to_ascii_uppercase();
        let mut parts = Vec::new();
        let mut start = 3;
        for (index, &ch) in wide.iter().enumerate().skip(3) {
            if ch == b'\\' as u16 || ch == b'/' as u16 {
                if index == start {
                    return None;
                }
                let part = &wide[start..index];
                if !valid_component(part) {
                    return None;
                }
                parts.push(part.to_vec());
                start = index + 1;
            }
        }
        if start == wide.len() {
            return None;
        }
        let part = &wide[start..];
        if !valid_component(part) {
            return None;
        }
        parts.push(part.to_vec());
        Some((drive, parts))
    }

    fn windows_io_error(error: windows::core::Error) -> io::Error {
        let code = error.code().0 as u32;
        let win32 = if code & 0xFFFF_0000 == 0x8007_0000 {
            code & 0x0000_FFFF
        } else {
            code
        };
        io::Error::from_raw_os_error(win32 as i32)
    }

    fn ensure_local_drive(drive: u8) -> Result<(), String> {
        let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
        match unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } {
            // DRIVE_REMOTE is a mapped network drive; only local volume types pass.
            DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_CDROM | DRIVE_RAMDISK => Ok(()),
            DRIVE_REMOTE => Err(LOCAL_ERROR.into()),
            DRIVE_UNKNOWN | DRIVE_NO_ROOT_DIR => {
                Err(file_error(io::Error::from(io::ErrorKind::NotFound)))
            }
            _ => Err(LOCAL_ERROR.into()),
        }
    }

    fn create_handle(
        wide: &[u16],
        access: FILE_ACCESS_RIGHTS,
        backup_semantics: bool,
    ) -> Result<File, String> {
        let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
        if backup_semantics {
            flags |= FILE_FLAG_BACKUP_SEMANTICS;
        }
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                access.0,
                FILE_SHARE_READ,
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
        }
        .map_err(|error| file_error(windows_io_error(error)))?;
        Ok(unsafe { File::from_raw_handle(handle.0) })
    }

    fn is_expected_dos_path(handle: HANDLE, drive: u8) -> Result<bool, String> {
        // A local drive handle resolves to \\?\<drive>:\...; UNC, volume-GUID,
        // and device namespaces are rejected.
        let mut buffer = [0u16; 32_768];
        let len = unsafe { GetFinalPathNameByHandleW(handle, &mut buffer, VOLUME_NAME_DOS) };
        if len == 0 {
            return Err(file_error(io::Error::last_os_error()));
        }
        let len = len as usize;
        if len >= buffer.len() {
            return Ok(false);
        }
        let path = &buffer[..len];
        let path = match path.iter().position(|&ch| ch == 0) {
            Some(end) => &path[..end],
            None => path,
        };
        let expected = [
            b'\\' as u16,
            b'\\' as u16,
            b'?' as u16,
            b'\\' as u16,
            drive as u16,
            b':' as u16,
            b'\\' as u16,
        ];
        if path.len() < expected.len() || path[..4] != expected[..4] {
            return Ok(false);
        }
        let drive_matches = path[4] == expected[4] || path[4] == drive.to_ascii_lowercase() as u16;
        Ok(drive_matches && path[5] == expected[5] && path[6] == expected[6])
    }

    fn inspect_handle(
        file: &File,
        drive: u8,
        root_serial: Option<u32>,
    ) -> Result<HandleInfo, String> {
        let handle = HANDLE(file.as_raw_handle());
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(handle, &mut info) }
            .map_err(|error| file_error(windows_io_error(error)))?;
        let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
        unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileAttributeTagInfo,
                &mut tag as *mut FILE_ATTRIBUTE_TAG_INFO as *mut c_void,
                size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        }
        .map_err(|error| file_error(windows_io_error(error)))?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || tag.ReparseTag != 0
        {
            return Err(LINK_ERROR.into());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DEVICE.0 != 0
            || unsafe { GetFileType(handle) } != FILE_TYPE_DISK
        {
            return Err(LOCAL_ERROR.into());
        }
        if let Some(serial) = root_serial {
            if info.dwVolumeSerialNumber != serial {
                return Err(LOCAL_ERROR.into());
            }
        }
        if !is_expected_dos_path(handle, drive)? {
            return Err(LOCAL_ERROR.into());
        }
        Ok(HandleInfo {
            attributes: info.dwFileAttributes,
            volume_serial: info.dwVolumeSerialNumber,
            file_id: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            len: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
            links: info.nNumberOfLinks,
        })
    }

    pub(super) fn open(path: &Path) -> Result<LocalFile, String> {
        let (drive, parts) = parse_local_path(path).ok_or_else(|| LOCAL_ERROR.to_string())?;
        ensure_local_drive(drive)?;

        let mut current = vec![drive as u16, b':' as u16, b'\\' as u16];
        let mut root_wide = current.clone();
        root_wide.push(0);
        let root_file = create_handle(&root_wide, FILE_READ_ATTRIBUTES, true)?;
        let root_info = inspect_handle(&root_file, drive, None)?;
        if root_info.attributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
            return Err(LOCAL_ERROR.into());
        }
        let root_serial = root_info.volume_serial;
        let mut handles = vec![root_file];

        let parent_count = parts.len().saturating_sub(1);
        for part in &parts[..parent_count] {
            if current.last() != Some(&(b'\\' as u16)) {
                current.push(b'\\' as u16);
            }
            current.extend_from_slice(part);
            let mut wide = current.clone();
            wide.push(0);
            let directory = create_handle(&wide, FILE_READ_ATTRIBUTES, true)?;
            let info = inspect_handle(&directory, drive, Some(root_serial))?;
            if info.attributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
                return Err(file_error(io::Error::from(io::ErrorKind::NotFound)));
            }
            handles.push(directory);
        }

        if current.last() != Some(&(b'\\' as u16)) {
            current.push(b'\\' as u16);
        }
        current.extend_from_slice(parts.last().expect("validated path has a file component"));
        let mut wide = current;
        wide.push(0);

        let metadata_file = create_handle(&wide, FILE_READ_ATTRIBUTES, true)?;
        let metadata_info = inspect_handle(&metadata_file, drive, Some(root_serial))?;
        if metadata_info.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            return Err(LINK_ERROR.into());
        }
        if metadata_info.links > 1 {
            return Err(LINK_ERROR.into());
        }
        if metadata_info.len > MAX_FILE {
            return Err(FILE_ERROR.into());
        }
        handles.push(metadata_file);

        let file = create_handle(&wide, FILE_READ_DATA | FILE_READ_ATTRIBUTES, true)?;
        let file_info = inspect_handle(&file, drive, Some(root_serial))?;
        if file_info.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            return Err(LINK_ERROR.into());
        }
        if file_info.links > 1 {
            return Err(LINK_ERROR.into());
        }
        if file_info.len > MAX_FILE {
            return Err(FILE_ERROR.into());
        }
        if file_info.file_id != metadata_info.file_id {
            return Err(READ_ERROR.into());
        }

        Ok(LocalFile {
            _handles: handles,
            file,
            len: file_info.len,
        })
    }
}

#[cfg(windows)]
fn open_local_file(path: &Path) -> Result<LocalFile, String> {
    windows_file::open(path)
}

#[cfg(not(windows))]
fn open_local_file(path: &Path) -> Result<LocalFile, String> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::MetadataExt;

    let bytes = path.as_os_str().as_encoded_bytes();
    if !bytes.starts_with(b"/") || bytes.starts_with(b"//") || bytes.contains(&0) {
        return Err(LOCAL_ERROR.into());
    }
    let mut parts = Vec::new();
    for segment in bytes[1..].split(|&byte| byte == b'/') {
        if segment.is_empty() || segment == b"." || segment == b".." {
            return Err(LOCAL_ERROR.into());
        }
        parts.push(OsString::from_vec(segment.to_vec()));
    }
    if parts.is_empty() {
        return Err(LOCAL_ERROR.into());
    }

    let mut current = std::path::PathBuf::from("/");
    for part in &parts[..parts.len() - 1] {
        current.push(part);
        let metadata = std::fs::symlink_metadata(&current).map_err(file_error)?;
        if metadata.file_type().is_symlink() {
            return Err(LINK_ERROR.into());
        }
        if !metadata.is_dir() {
            return Err(file_error(io::Error::from(io::ErrorKind::NotFound)));
        }
    }
    current.push(&parts[parts.len() - 1]);
    let metadata = std::fs::symlink_metadata(&current).map_err(file_error)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(LINK_ERROR.into());
    }
    if metadata.nlink() > 1 {
        return Err(LINK_ERROR.into());
    }
    if metadata.len() > MAX_FILE {
        return Err(FILE_ERROR.into());
    }
    let file = File::open(&current).map_err(file_error)?;
    let opened = file.metadata().map_err(file_error)?;
    if !opened.is_file() || opened.dev() != metadata.dev() || opened.ino() != metadata.ino() {
        return Err(READ_ERROR.into());
    }
    if opened.nlink() > 1 {
        return Err(LINK_ERROR.into());
    }
    Ok(LocalFile {
        _handles: Vec::new(),
        file,
        len: metadata.len(),
    })
}

// The WebP backend can seek beyond EOF while indexing metadata. Check all
// padded ranges against their enclosing slice before it reads EXIF or pixels.
fn webp_chunks(mut bytes: &[u8], in_frame: bool) -> Option<()> {
    while !bytes.is_empty() {
        let (header, body) = bytes.split_at_checked(8)?;
        let len = u32::from_le_bytes(header[4..].try_into().ok()?) as usize;
        let (payload, rest) = body.split_at_checked(len)?;
        match &header[..4] {
            b"VP8X" if len != 10 => return None,
            b"ANMF" if in_frame => return None,
            b"ANMF" => webp_chunks(payload.get(16..)?, true)?,
            _ => {}
        }
        bytes = rest.get(len & 1..)?;
    }
    Some(())
}

fn valid_webp_container(bytes: &[u8]) -> bool {
    let Some(header) = bytes.first_chunk::<12>() else {
        return false;
    };
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    &header[..4] == b"RIFF"
        && &header[8..] == b"WEBP"
        && len as usize == bytes.len() - 8
        && webp_chunks(&bytes[12..], false).is_some()
}

pub fn read(path: &Path) -> Result<Arc<RenderImage>, String> {
    let mut source = open_local_file(path)?;
    if source.len > MAX_FILE {
        return Err(FILE_ERROR.into());
    }
    // Sniff the supported signatures before buffering the rest. Keep the
    // entire read bounded even if the file grows after the metadata check.
    let mut bytes = Vec::with_capacity(12);
    let mut input = (&mut source.file).take(MAX_FILE + 1);
    (&mut input)
        .take(12)
        .read_to_end(&mut bytes)
        .map_err(file_error)?;
    let format = image::guess_format(&bytes).map_err(decode_error)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err("请选择 PNG、JPEG 或 WebP 图片。".into());
    }
    bytes.reserve_exact((source.len as usize + 1).saturating_sub(bytes.len()));
    input.read_to_end(&mut bytes).map_err(file_error)?;
    drop(source);
    let encoded = bytes.len() as u64;
    if encoded > MAX_FILE {
        return Err(FILE_ERROR.into());
    }
    if format == ImageFormat::WebP && !valid_webp_container(&bytes) {
        return Err(DECODE_ERROR.into());
    }
    let budget = MAX_DECODE_BYTES - encoded;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(budget);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(decode_error)?;
    let (w, h) = decoder.dimensions();
    let pixels = u64::from(w) * u64::from(h);
    if pixels > MAX_PIXELS {
        return Err(SIZE_ERROR.into());
    }
    // Rotation can keep two original buffers live, and conversion can
    // require four channels even when the source is grayscale.
    if decoder.total_bytes().max(pixels * 4) > budget / 2 {
        return Err(SIZE_ERROR.into());
    }
    let orientation = decoder.orientation().map_err(decode_error)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    picture.apply_orientation(orientation);
    if picture.width() > 3840 || picture.height() > 3840 {
        picture = picture.thumbnail(3840, 3840);
    }
    // GPUI's atlas expects BGRA bytes, including for a still frame.
    let mut buffer = picture.into_rgba8();
    for pixel in buffer.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}
