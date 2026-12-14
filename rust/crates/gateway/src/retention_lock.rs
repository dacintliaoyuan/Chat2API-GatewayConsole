//! Cross-process writer/cleanup coordination for per-instance data files.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

/// An exclusive advisory lock held while one writer or retention operation owns a
/// data file. The lock file is a sibling and remains on disk so every process can
/// open the same object.
#[derive(Debug)]
pub struct RetentionLock {
    file: File,
    path: PathBuf,
}

impl RetentionLock {
    pub(crate) fn for_writer(path: &Path, desktop: bool) -> std::io::Result<Option<Self>> {
        desktop
            .then(|| Self::acquire(path))
            .transpose()
            .map_err(std::io::Error::other)
    }

    pub fn acquire(path: &Path) -> Result<Self, String> {
        let lock_path = lock_path(path)?;
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("创建保留锁目录失败：{error}"))?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|error| format!("打开保留锁失败（{}）：{error}", lock_path.display()))?;
        crate::login::profile::lock_exclusive(&file)
            .map_err(|error| format!("获取保留锁失败（{}）：{error}", lock_path.display()))?;
        Ok(Self {
            file,
            path: lock_path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RetentionLock {
    fn drop(&mut self) {
        crate::login::profile::platform_unlock(&self.file);
    }
}

fn lock_path(path: &Path) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| format!("数据文件没有文件名：{}", path.display()))?;
    let mut lock_name = name.to_os_string();
    lock_name.push(".retention.lock");
    Ok(parent.join(lock_name))
}
