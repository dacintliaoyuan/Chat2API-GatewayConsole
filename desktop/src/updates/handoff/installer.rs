use crate::updates::{staging, UpdateVersion};
use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ,
};

const PRODUCT_NAME: &str = "UM2API";
const MAX_VERSION_INFO_BYTES: u32 = 16 * 1024 * 1024;
const MAX_VERSION_STRING_CHARS: usize = 512;
const MAX_TRANSLATIONS: usize = 256;

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub(super) fn check_version(path: &Path, expected: UpdateVersion) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("安装程序路径缺少父目录"))?;
    let _directories =
        staging::hold_directories(parent).map_err(|_| invalid("安装程序父目录无效"))?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    staging::validate_handoff_file(&file)?;
    let path_wide = wide_path(path);
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(path_wide.as_ptr()), None) };
    if size == 0 {
        return Err(invalid("安装程序不包含可读取的版本资源"));
    }
    if size > MAX_VERSION_INFO_BYTES {
        return Err(invalid("安装程序版本资源过大"));
    }
    let mut buffer = vec![0u8; size as usize];
    unsafe {
        GetFileVersionInfoW(
            PCWSTR(path_wide.as_ptr()),
            None,
            size,
            buffer.as_mut_ptr().cast(),
        )
        .map_err(|_| invalid("读取安装程序版本资源失败"))?;
    }
    let result = matches_version_info(&buffer, expected);
    drop(file);
    result
}

fn version_matches(product_name: &str, product_version: &str, expected: UpdateVersion) -> bool {
    product_name == PRODUCT_NAME && product_version == expected.to_string()
}

fn parse_translations(bytes: &[u8]) -> io::Result<Vec<(u16, u16)>> {
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return Err(invalid("安装程序翻译表长度无效"));
    }
    let count = bytes.len() / 4;
    if count > MAX_TRANSLATIONS {
        return Err(invalid("安装程序翻译表条目过多"));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|chunk| {
            (
                u16::from_le_bytes([chunk[0], chunk[1]]),
                u16::from_le_bytes([chunk[2], chunk[3]]),
            )
        })
        .collect())
}

fn decode_version_string(bytes: &[u8]) -> io::Result<String> {
    if bytes.is_empty() || bytes.len() % 2 != 0 {
        return Err(invalid("安装程序版本字符串长度无效"));
    }
    let count = bytes.len() / 2;
    if count > MAX_VERSION_STRING_CHARS {
        return Err(invalid("安装程序版本字符串过长"));
    }
    let mut units = Vec::with_capacity(count);
    for chunk in bytes.chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    if units.last() == Some(&0) {
        units.pop();
    }
    while units.last() == Some(&0x20) {
        units.pop();
    }
    if units.is_empty() || units.contains(&0) {
        return Err(invalid("安装程序版本字符串包含无效终止符"));
    }
    String::from_utf16(&units).map_err(|_| invalid("安装程序版本字符串不是有效 UTF-16"))
}

fn matches_version_info(buffer: &[u8], expected: UpdateVersion) -> io::Result<()> {
    if buffer.is_empty() {
        return Err(invalid("安装程序版本资源为空"));
    }
    let translations = query_value(buffer, &wide("\\VarFileInfo\\Translation"), 1)?;
    let translations = parse_translations(translations)?;
    for (language, code_page) in translations {
        let prefix = format!("\\StringFileInfo\\{language:04x}{code_page:04x}\\");
        let product_name = query_value(buffer, &wide(&format!("{prefix}ProductName")), 2)
            .and_then(decode_version_string)?;
        let product_version = query_value(buffer, &wide(&format!("{prefix}ProductVersion")), 2)
            .and_then(decode_version_string)?;
        if !version_matches(&product_name, &product_version, expected) {
            return Err(invalid("安装程序产品名或版本不匹配"));
        }
    }
    Ok(())
}

fn query_value<'a>(buffer: &'a [u8], subblock: &[u16], unit_bytes: usize) -> io::Result<&'a [u8]> {
    let mut pointer: *mut c_void = std::ptr::null_mut();
    let mut length = 0u32;
    let found = unsafe {
        VerQueryValueW(
            buffer.as_ptr().cast(),
            PCWSTR(subblock.as_ptr()),
            &mut pointer,
            &mut length,
        )
    };
    if !found.as_bool() || pointer.is_null() || length == 0 {
        return Err(invalid("缺少安装程序版本字符串"));
    }
    let byte_length = (length as usize)
        .checked_mul(unit_bytes)
        .ok_or_else(|| invalid("安装程序版本资源长度溢出"))?;
    let base = buffer.as_ptr() as usize;
    let buffer_end = base
        .checked_add(buffer.len())
        .ok_or_else(|| invalid("安装程序版本资源边界溢出"))?;
    let start = pointer as usize;
    let end = start
        .checked_add(byte_length)
        .ok_or_else(|| invalid("安装程序版本字符串边界溢出"))?;
    if start < base || end > buffer_end {
        return Err(invalid("安装程序版本资源越界"));
    }
    Ok(unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), byte_length) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn align4(bytes: &mut Vec<u8>) {
        while bytes.len() % 4 != 0 {
            bytes.push(0);
        }
    }

    fn push_utf16(bytes: &mut Vec<u8>, text: &str) {
        for unit in text.encode_utf16().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }

    fn finish_block(mut block: Vec<u8>) -> Vec<u8> {
        let length = block.len() as u16;
        block[0..2].copy_from_slice(&length.to_le_bytes());
        block
    }

    fn block_header(value_length: u16, block_type: u16, key: &str) -> Vec<u8> {
        let mut block = Vec::new();
        block.extend_from_slice(&0u16.to_le_bytes());
        block.extend_from_slice(&value_length.to_le_bytes());
        block.extend_from_slice(&block_type.to_le_bytes());
        push_utf16(&mut block, key);
        align4(&mut block);
        block
    }

    fn string_block(key: &str, value: &str) -> Vec<u8> {
        let units = value
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>();
        let mut block = block_header(units.len() as u16, 1, key);
        for unit in units {
            block.extend_from_slice(&unit.to_le_bytes());
        }
        align4(&mut block);
        finish_block(block)
    }

    fn string_table(language: u16, code_page: u16, name: &str, version: &str) -> Vec<u8> {
        let mut block = block_header(0, 1, &format!("{language:04x}{code_page:04x}"));
        block.extend(string_block("ProductName", name));
        block.extend(string_block("ProductVersion", version));
        finish_block(block)
    }

    fn string_file_info(tables: &[(u16, u16, &str, &str)]) -> Vec<u8> {
        let mut block = block_header(0, 1, "StringFileInfo");
        for (language, code_page, name, version) in tables {
            block.extend(string_table(*language, *code_page, name, version));
        }
        finish_block(block)
    }

    fn var_file_info(translations: &[(u16, u16)]) -> Vec<u8> {
        let mut var_block = block_header((translations.len() * 4) as u16, 0, "Translation");
        for (language, code_page) in translations {
            var_block.extend_from_slice(&language.to_le_bytes());
            var_block.extend_from_slice(&code_page.to_le_bytes());
        }
        align4(&mut var_block);
        let var_block = finish_block(var_block);

        let mut block = block_header(0, 0, "VarFileInfo");
        block.extend(var_block);
        finish_block(block)
    }

    fn version_resource(tables: &[(u16, u16, &str, &str)]) -> Vec<u8> {
        let mut fixed = vec![0u8; 52];
        fixed[0..4].copy_from_slice(&0xFEEF04BDu32.to_le_bytes());
        fixed[4..8].copy_from_slice(&0x00010000u32.to_le_bytes());
        fixed[32..36].copy_from_slice(&0x00040004u32.to_le_bytes());
        fixed[36..40].copy_from_slice(&1u32.to_le_bytes());

        let mut block = block_header(52, 0, "VS_VERSION_INFO");
        block.extend(fixed);
        align4(&mut block);
        block.extend(string_file_info(tables));
        let translations = tables
            .iter()
            .map(|(language, code_page, _, _)| (*language, *code_page))
            .collect::<Vec<_>>();
        block.extend(var_file_info(&translations));
        finish_block(block)
    }

    #[test]
    fn non_pe_file_is_rejected_with_invalid_data() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("not-an-installer.exe");
        std::fs::write(&path, b"plain text, not a PE image").unwrap();
        let error = check_version(&path, UpdateVersion::parse("1.0.0-rc.2").unwrap())
            .expect_err("非 PE 文件必须被拒绝");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn check_version_rejects_hardlinked_installer_before_reading_resource() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("installer.exe");
        let linked = tmp.path().join("linked.exe");
        std::fs::write(&path, b"plain text, not a PE image").unwrap();
        std::fs::hard_link(&path, &linked).unwrap();
        let error = check_version(&linked, UpdateVersion::parse("1.0.0-rc.2").unwrap())
            .expect_err("硬链接安装程序必须被拒绝");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn version_comparison_requires_exact_product_and_version() {
        let expected = UpdateVersion::parse("1.0.0-rc.2").unwrap();
        assert!(version_matches("UM2API", "1.0.0-rc.2", expected));
        assert!(!version_matches("UM2API", "1.0.0-rc.1", expected));
        assert!(!version_matches("UM2API", "1.0.0-rc.2 ", expected));
        assert!(!version_matches("um2api", "1.0.0-rc.2", expected));
        assert!(!version_matches("Other", "1.0.0-rc.2", expected));
    }

    #[test]
    fn translation_table_handles_multiple_entries_and_rejects_truncation() {
        let mut bytes = Vec::new();
        for (language, code_page) in [(0x0409u16, 0x04b0u16), (0x0804, 0x04b0)] {
            bytes.extend_from_slice(&language.to_le_bytes());
            bytes.extend_from_slice(&code_page.to_le_bytes());
        }
        assert_eq!(
            parse_translations(&bytes).unwrap(),
            vec![(0x0409, 0x04b0), (0x0804, 0x04b0)]
        );
        assert!(parse_translations(&[]).is_err());
        assert!(parse_translations(&bytes[..3]).is_err());
        let mut too_many = Vec::new();
        for index in 0..=MAX_TRANSLATIONS {
            too_many.extend_from_slice(&(index as u16).to_le_bytes());
            too_many.extend_from_slice(&0x04b0u16.to_le_bytes());
        }
        assert!(parse_translations(&too_many).is_err());
    }

    #[test]
    fn utf16_version_strings_respect_length_nul_and_surrogates() {
        let mut bytes = Vec::new();
        for unit in "1.0.0-rc.2\0".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_version_string(&bytes).unwrap(), "1.0.0-rc.2");
        let mut padded = Vec::new();
        for unit in "1.0.0-rc.2                                        \0".encode_utf16() {
            padded.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_version_string(&padded).unwrap(), "1.0.0-rc.2");
        assert!(decode_version_string(&bytes[..bytes.len() - 1]).is_err());
        let mut embedded = Vec::new();
        for unit in "1.0\0rc.2\0".encode_utf16() {
            embedded.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(decode_version_string(&embedded).is_err());
        let mut double_nul = Vec::new();
        for unit in "1.0.0-rc.2\0\0".encode_utf16() {
            double_nul.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(decode_version_string(&double_nul).is_err());
        let mut surrogate = Vec::new();
        for unit in [0xd800u16, 0x0000] {
            surrogate.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(decode_version_string(&surrogate).is_err());
        let mut too_long = Vec::new();
        for _ in 0..=MAX_VERSION_STRING_CHARS {
            too_long.extend_from_slice(&u16::from(b'a').to_le_bytes());
        }
        too_long.extend_from_slice(&0u16.to_le_bytes());
        assert!(decode_version_string(&too_long).is_err());
    }

    #[test]
    fn missing_or_empty_version_resource_is_rejected() {
        let expected = UpdateVersion::parse("1.0.0-rc.2").unwrap();
        let error = matches_version_info(&[], expected).expect_err("空版本资源必须被拒绝");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn version_resource_matches_across_translations_and_rejects_wrong_version() {
        let expected = UpdateVersion::parse("1.0.0-rc.2").unwrap();
        let matching = version_resource(&[
            (0x0409, 0x04b0, "UM2API", "1.0.0-rc.2"),
            (0x0804, 0x04b0, "UM2API", "1.0.0-rc.2"),
        ]);
        matches_version_info(&matching, expected).unwrap();

        let wrong_version = version_resource(&[
            (0x0409, 0x04b0, "UM2API", "1.0.0-rc.1"),
            (0x0804, 0x04b0, "UM2API", "1.0.0-rc.2"),
        ]);
        assert!(matches_version_info(&wrong_version, expected).is_err());

        let wrong_name = version_resource(&[(0x0409, 0x04b0, "Other", "1.0.0-rc.2")]);
        assert!(matches_version_info(&wrong_name, expected).is_err());
    }
}
