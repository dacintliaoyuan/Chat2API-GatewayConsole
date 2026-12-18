struct WindowsVersion {
    major: u32,
    minor: u32,
    patch: u32,
    revision: u32,
}

fn parse_version_number(raw: &str, name: &str) -> Result<u32, String> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("{name} must contain ASCII digits only"));
    }
    if raw.len() > 1 && raw.starts_with('0') {
        return Err(format!("{name} must not have leading zeros"));
    }
    if raw.len() > 5 {
        return Err(format!("{name} is outside 0..65535"));
    }
    let value = raw
        .parse::<u32>()
        .map_err(|_| format!("{name} is outside 0..65535"))?;
    if value > 65535 {
        return Err(format!("{name} is outside 0..65535"));
    }
    Ok(value)
}

fn parse_windows_version(version: &str) -> Result<WindowsVersion, String> {
    let (core, prerelease) = match version.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (version, None),
    };
    let mut parts = core.split('.');
    let major = parts
        .next()
        .ok_or_else(|| "version is missing major".to_string())
        .and_then(|raw| parse_version_number(raw, "major"))?;
    let minor = parts
        .next()
        .ok_or_else(|| "version is missing minor".to_string())
        .and_then(|raw| parse_version_number(raw, "minor"))?;
    let patch = parts
        .next()
        .ok_or_else(|| "version is missing patch".to_string())
        .and_then(|raw| parse_version_number(raw, "patch"))?;
    if parts.next().is_some() {
        return Err("version must have exactly MAJOR.MINOR.PATCH".to_string());
    }

    let revision = match prerelease {
        Some(prerelease) => {
            let (channel, raw_revision) = prerelease
                .split_once('.')
                .ok_or_else(|| "prerelease must be preview.N or rc.N".to_string())?;
            if channel != "preview" && channel != "rc" {
                return Err("prerelease channel must be preview or rc".to_string());
            }
            parse_version_number(raw_revision, "revision")?
        }
        None => 0,
    };

    Ok(WindowsVersion {
        major,
        minor,
        patch,
        revision,
    })
}

fn main() {
    // GPUI's layout tree can recurse deeply while the first frame builds; the
    // 32 MB reservation is address space only, so the committed stack stays at
    // the default. Keep it for the app binary.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-arg-bins=/STACK:33554432,1048576");
    }
    // Match the Windows shortcut installed by deploy-local-gateway.ps1.
    println!("cargo:rerun-if-changed=../assets/UM云端控制台.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    let version = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION is set by Cargo");
    let parsed = parse_windows_version(&version)
        .unwrap_or_else(|error| panic!("invalid CARGO_PKG_VERSION {version:?}: {error}"));
    #[cfg(windows)]
    {
        let macros = vec![
            format!("APP_VERSION_STRING=\"{version}\""),
            format!("APP_VERSION_MAJOR={}", parsed.major),
            format!("APP_VERSION_MINOR={}", parsed.minor),
            format!("APP_VERSION_PATCH={}", parsed.patch),
            format!("APP_VERSION_REVISION={}", parsed.revision),
        ];
        embed_resource::compile_for_everything("assets/app.rc", macros)
            .manifest_required()
            .expect("compile the Windows app resources");
    }
}
