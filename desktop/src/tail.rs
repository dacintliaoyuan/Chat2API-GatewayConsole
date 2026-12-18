//! Bounded tail reads for the app's own log files.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TailReadError {
    Missing,
    NotFile,
    Open(String),
    Metadata(String),
    Seek(String),
    Read(String),
}

impl std::fmt::Display for TailReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => formatter.write_str("日志文件不存在"),
            Self::NotFile => formatter.write_str("日志路径不是文件"),
            Self::Open(reason) => write!(formatter, "打开日志失败：{reason}"),
            Self::Metadata(reason) => write!(formatter, "读取日志大小失败：{reason}"),
            Self::Seek(reason) => write!(formatter, "定位日志失败：{reason}"),
            Self::Read(reason) => write!(formatter, "读取日志失败：{reason}"),
        }
    }
}

impl TailReadError {
    pub(crate) fn user_message(&self) -> String {
        match self {
            Self::Missing => "本实例运行日志尚未生成。".to_string(),
            Self::NotFile => "本实例运行日志暂不可读，日志路径不是文件。".to_string(),
            Self::Open(reason) => {
                format!("本实例运行日志暂不可读，无法打开：{reason}")
            }
            Self::Metadata(reason) => {
                format!("本实例运行日志暂不可读，无法读取大小：{reason}")
            }
            Self::Seek(reason) => {
                format!("本实例运行日志暂不可读，无法定位：{reason}")
            }
            Self::Read(reason) => {
                format!("本实例运行日志暂不可读，读取失败：{reason}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TailWindow {
    pub bytes: Vec<u8>,
    pub window_truncated: bool,
}

/// Reads at most `max_bytes` from the end of `path`.
///
/// A partial first line is dropped when the read started in the middle of the
/// file, so callers never receive half a JSONL record. A missing file is an
/// error; an empty file returns an empty string.
pub fn read_tail(path: &Path, max_bytes: u64) -> Result<String, String> {
    read_tail_window(path, max_bytes)
        .map(|window| String::from_utf8_lossy(&window.bytes).into_owned())
        .map_err(|error| format!("{error}（{}）", path.display()))
}

pub(crate) fn read_tail_window(path: &Path, max_bytes: u64) -> Result<TailWindow, TailReadError> {
    let mut file = std::fs::File::open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            TailReadError::Missing
        } else if path.metadata().is_ok_and(|metadata| metadata.is_dir()) {
            TailReadError::NotFile
        } else {
            TailReadError::Open(error.to_string())
        }
    })?;
    let metadata = file
        .metadata()
        .map_err(|error| TailReadError::Metadata(error.to_string()))?;
    let length = metadata.len();
    if !metadata.is_file() {
        return Err(TailReadError::NotFile);
    }
    let start = length.saturating_sub(max_bytes);
    let read_from = start.saturating_sub(1);
    file.seek(SeekFrom::Start(read_from))
        .map_err(|error| TailReadError::Seek(error.to_string()))?;
    let mut bytes = vec![0; (length - read_from) as usize];
    file.read_exact(&mut bytes)
        .map_err(|error| TailReadError::Read(error.to_string()))?;
    let mut data_start = 0usize;
    if start > 0 {
        if bytes.first() == Some(&b'\n') {
            data_start = 1;
        } else if let Some(index) = bytes.iter().position(|byte| *byte == b'\n') {
            data_start = index + 1;
        } else {
            data_start = bytes.len();
        }
    }
    Ok(TailWindow {
        bytes: bytes.split_off(data_start),
        window_truncated: start > 0,
    })
}
