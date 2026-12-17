use std::ffi::c_void;

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use zeroize::{Zeroize, Zeroizing};

use super::{Credentials, CREDENTIALS_VERSION};

pub(super) const INVALID_MESSAGE: &str = "已保存的凭据不可用，请重新登录";
const PROTECTED_FORMAT: &str = "windows-dpapi-current-user";
const PROTECTED_VERSION: i64 = 1;
const ENTROPY: &[u8] = b"um2api-desktop-credentials-dpapi-current-user-v1";

#[derive(Serialize)]
struct PlainCredentialsOut<'a> {
    version: i64,
    account: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlainCredentialsIn {
    version: i64,
    account: Zeroizing<String>,
    password: Zeroizing<String>,
}

#[derive(Serialize)]
struct ProtectedCredentialsOut<'a> {
    format: &'a str,
    version: i64,
    ciphertext: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProtectedCredentialsIn {
    format: String,
    version: i64,
    ciphertext: String,
}

pub(super) fn encode_credentials(credentials: &Credentials) -> Result<String, String> {
    let ciphertext = {
        let plaintext = Zeroizing::new(
            serde_json::to_vec(&PlainCredentialsOut {
                version: CREDENTIALS_VERSION,
                account: credentials.account.trim(),
                password: &credentials.password,
            })
            .map_err(|_| "序列化凭据失败".to_string())?,
        );
        protect(plaintext.as_slice())?
    };
    let ciphertext_hex = encode_hex(ciphertext.as_slice("保护凭据失败")?);
    drop(ciphertext);
    let wrapper = serde_json::to_string_pretty(&ProtectedCredentialsOut {
        format: PROTECTED_FORMAT,
        version: PROTECTED_VERSION,
        ciphertext: &ciphertext_hex,
    })
    .map_err(|_| "序列化凭据失败".to_string())?;
    Ok(format!("{wrapper}\n"))
}

pub(super) fn decode_credentials(bytes: &[u8]) -> Result<Credentials, String> {
    // Only classify the outer document. Never expose a JSON field, DPAPI
    // error or the contents of a decrypted payload in a user-facing message.
    let file: ProtectedCredentialsIn = serde_json::from_slice(bytes).map_err(|error| {
        if error.is_syntax() || error.is_eof() {
            "凭据文件不是有效 JSON，请重新登录".to_string()
        } else {
            invalid_message()
        }
    })?;
    if file.format != PROTECTED_FORMAT || file.version != PROTECTED_VERSION {
        return Err(invalid_message());
    }
    let ciphertext = Zeroizing::new(decode_hex(&file.ciphertext).ok_or_else(invalid_message)?);
    if ciphertext.is_empty() {
        return Err(invalid_message());
    }
    let mut document = {
        let plaintext = unprotect(ciphertext.as_slice())?;
        serde_json::from_slice::<PlainCredentialsIn>(plaintext.as_slice(INVALID_MESSAGE)?)
            .map_err(|_| invalid_message())?
    };
    if document.version != CREDENTIALS_VERSION {
        return Err(invalid_message());
    }
    let account = document.account.trim().to_string();
    if account.is_empty() || document.password.is_empty() {
        return Err(invalid_message());
    }
    let password = std::mem::take(&mut *document.password);
    Ok(Credentials { account, password })
}

fn protect(plaintext: &[u8]) -> Result<LocalBlob, String> {
    let input_len = u32::try_from(plaintext.len()).map_err(|_| "序列化凭据失败".to_string())?;
    if input_len == 0 {
        return Err("序列化凭据失败".to_string());
    }
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: ENTROPY.len() as u32,
        pbData: ENTROPY.as_ptr().cast_mut(),
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: input_len,
        pbData: plaintext.as_ptr().cast_mut(),
    };
    let mut output = LocalBlob::default();
    // SAFETY: `input` borrows `plaintext` and `entropy_blob` borrows the static
    // `ENTROPY` for the call; DPAPI only reads those buffers. `output` is a
    // writable blob initialized to null. `CRYPTPROTECT_UI_FORBIDDEN` prevents UI.
    // On success Windows allocates `output.pbData` with LocalAlloc, and `LocalBlob`
    // owns and frees that allocation on drop.
    let result = unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )
    };
    if result.is_err() {
        return Err("保护凭据失败".to_string());
    }
    Ok(output)
}

fn unprotect(ciphertext: &[u8]) -> Result<LocalBlob, String> {
    let input_len = u32::try_from(ciphertext.len()).map_err(|_| invalid_message())?;
    if input_len == 0 {
        return Err(invalid_message());
    }
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: ENTROPY.len() as u32,
        pbData: ENTROPY.as_ptr().cast_mut(),
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: input_len,
        pbData: ciphertext.as_ptr().cast_mut(),
    };
    let mut output = LocalBlob::default();
    // SAFETY: `input` borrows `ciphertext` and `entropy_blob` borrows the static
    // `ENTROPY` for the call; DPAPI only reads those buffers. `output` is a
    // writable blob initialized to null. `CRYPTPROTECT_UI_FORBIDDEN` prevents UI.
    // On success Windows allocates `output.pbData` with LocalAlloc, and `LocalBlob`
    // owns and frees that allocation on drop.
    let result = unsafe {
        CryptUnprotectData(
            &input,
            None,
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )
    };
    if result.is_err() {
        return Err(invalid_message());
    }
    Ok(output)
}

struct LocalBlob(CRYPT_INTEGER_BLOB);

impl LocalBlob {
    fn as_slice(&self, error: &str) -> Result<&[u8], String> {
        let len = usize::try_from(self.0.cbData).map_err(|_| error.to_string())?;
        if len == 0 || len > isize::MAX as usize || self.0.pbData.is_null() {
            return Err(error.to_string());
        }
        // SAFETY: on success DPAPI returns a LocalAlloc allocation of `cbData`
        // initialized bytes in `pbData`. `self` keeps that allocation alive for
        // the returned slice, and the checks above ensure a non-null pointer and
        // a length no larger than isize::MAX.
        Ok(unsafe { std::slice::from_raw_parts(self.0.pbData, len) })
    }
}

impl Default for LocalBlob {
    fn default() -> Self {
        Self(CRYPT_INTEGER_BLOB::default())
    }
}

impl Drop for LocalBlob {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            let len = self.0.cbData as usize;
            if len > 0 && len <= isize::MAX as usize {
                // SAFETY: on success DPAPI returns a LocalAlloc allocation of
                // `cbData` bytes in `pbData`. This LocalBlob still owns it and
                // is being dropped, so the mutable slice is valid until
                // `LocalFree` runs below.
                let bytes = unsafe { std::slice::from_raw_parts_mut(self.0.pbData, len) };
                bytes.zeroize();
            }
            // SAFETY: `pbData` is the LocalAlloc allocation returned by DPAPI
            // and has not been freed; `LocalFree` takes ownership once. The
            // return value is ignored because Drop cannot report cleanup failure.
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0.pbData.cast::<c_void>()))) };
            self.0.pbData = std::ptr::null_mut();
            self.0.cbData = 0;
        }
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() % 2 != 0 {
        return None;
    }
    let mut decoded = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let high = hex_nibble(pair[0])?;
        let low = hex_nibble(pair[1])?;
        decoded.push((high << 4) | low);
    }
    Some(decoded)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn invalid_message() -> String {
    INVALID_MESSAGE.to_string()
}
