#![cfg(windows)]

use std::ffi::c_void;
use std::fs;
use std::path::Path;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};
use windows::Win32::System::LibraryLoader::{
    FindResourceW, LoadLibraryExW, LOAD_LIBRARY_AS_DATAFILE,
};
use windows::Win32::UI::WindowsAndMessaging::RT_GROUP_ICON;

const EXPECTED_STACK_RESERVE: u64 = 33_554_432;
const EXPECTED_STACK_COMMIT: u64 = 1_048_576;

fn expected_version_parts(version: &str) -> (u32, u32, u32, u32) {
    let (numeric, suffix) = match version.split_once('-') {
        Some((numeric, suffix)) => (numeric, Some(suffix)),
        None => (version, None),
    };
    let mut parts = numeric.split('.');
    let major = parts.next().expect("major").parse().expect("major number");
    let minor = parts.next().expect("minor").parse().expect("minor number");
    let patch = parts.next().expect("patch").parse().expect("patch number");
    assert!(parts.next().is_none());
    let revision = match suffix {
        Some(suffix) => {
            let (channel, revision) = suffix.split_once('.').expect("channel revision");
            assert!(channel == "preview" || channel == "rc");
            revision.parse().expect("revision number")
        }
        None => 0,
    };
    (major, minor, patch, revision)
}

fn read_version_resource(path: &Path) -> (VS_FIXEDFILEINFO, String, String, String) {
    let wide_path = HSTRING::from(path.to_string_lossy().as_ref());
    unsafe {
        let size = GetFileVersionInfoSizeW(&wide_path, None);
        assert_ne!(size, 0, "缺少版本资源：{}", path.display());
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&wide_path, None, size, data.as_mut_ptr().cast())
            .unwrap_or_else(|error| panic!("无法读取版本资源 {}：{error}", path.display()));

        let mut fixed_ptr = std::ptr::null_mut::<c_void>();
        let mut fixed_len = 0u32;
        assert!(
            VerQueryValueW(
                data.as_ptr().cast(),
                w!("\\"),
                &mut fixed_ptr,
                &mut fixed_len,
            )
            .as_bool(),
            "缺少 VS_FIXEDFILEINFO：{}",
            path.display()
        );
        assert!(fixed_len as usize >= std::mem::size_of::<VS_FIXEDFILEINFO>());
        let fixed = std::ptr::read_unaligned(fixed_ptr.cast::<VS_FIXEDFILEINFO>());

        let mut translation_ptr = std::ptr::null_mut::<c_void>();
        let mut translation_len = 0u32;
        assert!(
            VerQueryValueW(
                data.as_ptr().cast(),
                w!("\\VarFileInfo\\Translation"),
                &mut translation_ptr,
                &mut translation_len,
            )
            .as_bool(),
            "缺少版本资源语言：{}",
            path.display()
        );
        assert!(translation_len >= 4);
        let language = std::ptr::read_unaligned(translation_ptr.cast::<u16>());
        let codepage =
            std::ptr::read_unaligned((translation_ptr as *const u8).add(2).cast::<u16>());

        let query = |name: &str| {
            let subblock = HSTRING::from(format!(
                "\\StringFileInfo\\{language:04x}{codepage:04x}\\{name}"
            ));
            let mut value_ptr = std::ptr::null_mut::<c_void>();
            let mut value_len = 0u32;
            assert!(
                VerQueryValueW(
                    data.as_ptr().cast(),
                    &subblock,
                    &mut value_ptr,
                    &mut value_len,
                )
                .as_bool(),
                "缺少版本字段 {name}：{}",
                path.display()
            );
            let chars = std::slice::from_raw_parts(value_ptr.cast::<u16>(), value_len as usize);
            let end = chars.iter().position(|&ch| ch == 0).unwrap_or(chars.len());
            String::from_utf16(&chars[..end]).expect("版本字段必须是 UTF-16")
        };

        (
            fixed,
            query("ProductName"),
            query("ProductVersion"),
            query("FileVersion"),
        )
    }
}

fn assert_native_version_resource(path: &Path) {
    let (fixed, product_name, product_version, file_version) = read_version_resource(path);
    let expected = env!("CARGO_PKG_VERSION");
    let (major, minor, patch, revision) = expected_version_parts(expected);
    let expected_ms = (major << 16) | minor;
    let expected_ls = (patch << 16) | revision;

    assert_eq!(product_name, "UM2API", "{}", path.display());
    assert_eq!(product_version, expected, "{}", path.display());
    assert_eq!(file_version, expected, "{}", path.display());
    assert_eq!(fixed.dwSignature, 0xFEEF04BD, "{}", path.display());
    assert_eq!(fixed.dwFileVersionMS, expected_ms, "{}", path.display());
    assert_eq!(fixed.dwFileVersionLS, expected_ls, "{}", path.display());
    assert_eq!(fixed.dwProductVersionMS, expected_ms, "{}", path.display());
    assert_eq!(fixed.dwProductVersionLS, expected_ls, "{}", path.display());
}

fn assert_group_icon(path: &Path) {
    let wide_path = HSTRING::from(path.to_string_lossy().as_ref());
    unsafe {
        let module = LoadLibraryExW(&wide_path, None, LOAD_LIBRARY_AS_DATAFILE)
            .unwrap_or_else(|error| panic!("无法读取资源 {}：{error}", path.display()));
        let resource = FindResourceW(Some(module), PCWSTR::from_raw(101 as _), RT_GROUP_ICON);
        let found = !resource.is_invalid();
        let _ = FreeLibrary(module);
        assert!(found, "缺少图标资源：{}", path.display());
    }
}

fn assert_app_stack(path: &Path) {
    let bytes = fs::read(path).unwrap_or_else(|error| panic!("{}：{error}", path.display()));
    let pe_offset = read_u32(&bytes, 0x3c) as usize;
    assert_eq!(&bytes[pe_offset..pe_offset + 4], b"PE\0\0");
    let optional_offset = pe_offset + 24;
    assert_eq!(read_u16(&bytes, optional_offset), 0x20b);
    assert_eq!(
        read_u64(&bytes, optional_offset + 72),
        EXPECTED_STACK_RESERVE
    );
    assert_eq!(
        read_u64(&bytes, optional_offset + 80),
        EXPECTED_STACK_COMMIT
    );
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

#[test]
fn app_binary_has_version_icon_and_stack_resources() {
    let path = Path::new(env!("CARGO_BIN_EXE_um-desktop"));
    assert_native_version_resource(path);
    assert_group_icon(path);
    assert_app_stack(path);
}

#[test]
fn integration_test_binary_has_native_version_and_icon_resources() {
    let path = std::env::current_exe().expect("current exe");
    assert_native_version_resource(&path);
    assert_group_icon(&path);
}
