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
    assert_eq!(env!("CARGO_PKG_VERSION"), "1.0.0-rc.2");
    assert_eq!(
        UpdateVersion::parse_installed(env!("CARGO_PKG_VERSION")).expect("可检查更新的应用版本"),
        UpdateVersion::parse("1.0.0-rc.2").expect("目标版本")
    );
}

#[test]
#[ignore = "需要本机已签名成品。由 release_candidate.py 单独指定，禁止跳过"]
fn signed_candidate_matches_application() {
    use std::{fs, path::PathBuf};
    use um_desktop::updates::{
        verify_attachment_stream, verify_selected_update, GithubRelease, UpdateChannel,
    };

    let root = PathBuf::from(std::env::var_os("UM2API_RELEASE_PROOF").expect("候选目录"));
    let info: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("acceptance.json")).unwrap()).unwrap();
    let previous = UpdateVersion::parse(info["previous"].as_str().unwrap()).unwrap();
    let expected = env!("CARGO_PKG_VERSION");
    assert_eq!(info["version"], expected);
    let release = GithubRelease {
        tag_name: format!("v{expected}"),
        prerelease: true,
        draft: false,
    };
    let manifest = fs::read(root.join("updates/UM2API-update.json")).unwrap();
    let signature = fs::read(root.join("updates/UM2API-update.json.sig")).unwrap();
    let verify = |channel| {
        verify_selected_update(
            &BUILTIN_UPDATE_PUBLIC_KEY.unwrap(),
            previous,
            channel,
            &release,
            &manifest,
            &signature,
        )
    };
    let checked = verify(UpdateChannel::Preview).unwrap();
    assert!(matches!(
        verify(UpdateChannel::Stable),
        Err(um_desktop::updates::UpdateError::ChannelRejected)
    ));
    for file in [checked.installer, checked.portable] {
        let mut input = fs::File::open(root.join("packages").join(file.name)).unwrap();
        verify_attachment_stream(&mut input, &file, || false).unwrap();
    }
}
