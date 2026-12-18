//! 在隔离目录对两份真实发行 ZIP 执行生产解压、替换、回滚与再升级。
#![cfg(windows)]

use ring::digest::{digest, SHA256};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use um_desktop::updates::{
    archive::extract_portable_archive_from_file,
    replace::{self, CommitOutcome, RollbackOutcome},
};

const NAMES: [&str; 5] = [
    "UM2API.exe",
    "um-gateway.exe",
    "Readme.txt",
    "ThirdParty.zip",
    "portable.flag",
];

fn unpack(variable: &str, location: &Path) -> PathBuf {
    fs::create_dir(location).unwrap();
    let zip = File::open(std::env::var_os(variable).expect("需要待验收的成品")).unwrap();
    extract_portable_archive_from_file(&zip, location, || false).expect("生产解压器必须接受成品")
}

fn hashes(root: &Path) -> [Vec<u8>; 5] {
    NAMES.map(|name| {
        digest(&SHA256, &fs::read(root.join(name)).unwrap())
            .as_ref()
            .to_vec()
    })
}

#[test]
#[ignore = "由 check_windows_product.py 提供已核对的上版和本版便携包"]
fn recover_then_upgrade_the_real_portable_package() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let installed = unpack("UM2API_TEST_PREVIOUS_ZIP", &root.join("installed"));
    let stage = unpack("UM2API_TEST_CURRENT_ZIP", &root.join("staging"));
    let old = hashes(&installed);
    let new = hashes(&stage);
    assert_ne!(old[0], new[0], "没有实际更换桌面程序");
    fs::create_dir(installed.join("data")).unwrap();
    let keep = [
        installed.join("data/fixture.dat"),
        installed.join("用户文件.txt"),
    ];
    for path in &keep {
        fs::write(path, b"keep").unwrap();
    }

    // 子进程尚未确认重启时撤销替换，所有文件都必须回到旧版。
    {
        let mut tx = replace::begin(&installed, &stage, || false).expect("首次替换");
        assert_eq!(hashes(&installed), new);
        assert_eq!(tx.rollback(), RollbackOutcome::Success);
    }
    assert_eq!(hashes(&installed), old);
    for path in &keep {
        assert_eq!(fs::read(path).unwrap(), b"keep");
    }

    let stage = unpack("UM2API_TEST_CURRENT_ZIP", &root.join("retry"));
    let mut tx = replace::begin(&installed, &stage, || false).expect("回滚后重新升级");
    assert_eq!(tx.commit(), CommitOutcome::Success);
    assert_eq!(hashes(&installed), new);
    for path in &keep {
        assert_eq!(fs::read(path).unwrap(), b"keep");
    }
    assert_eq!(fs::read_dir(&installed).unwrap().count(), NAMES.len() + 2);
}
