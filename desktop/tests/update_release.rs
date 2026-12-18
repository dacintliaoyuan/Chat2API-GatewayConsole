use um_desktop::updates::{flow::BUILTIN_UPDATE_PUBLIC_KEY, UpdateVersion};

#[test]
fn installed_release_trusts_the_pinned_update_key() {
    let public = BUILTIN_UPDATE_PUBLIC_KEY.expect("发行包必须含有更新公钥");
    let fingerprint = ring::digest::digest(&ring::digest::SHA256, &public)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    assert_eq!(
        fingerprint,
        "5f52a508ecb934fe22ce2b020376e2b416fa2fa79657f88380a08090fdf8644c"
    );
    assert_eq!(env!("CARGO_PKG_VERSION"), "1.0.0-rc.1");
    assert_eq!(
        UpdateVersion::parse_installed(env!("CARGO_PKG_VERSION")).expect("可检查更新的应用版本"),
        UpdateVersion::parse("1.0.0-rc.1").expect("目标版本")
    );
}
