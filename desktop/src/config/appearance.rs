use std::path::{Path, PathBuf};

const DEFAULT_IMAGE_OPACITY: u8 = 18;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DarkStyle {
    #[default]
    Gray,
    Black,
}

impl DarkStyle {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Gray => "gray",
            Self::Black => "black",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "gray" => Some(Self::Gray),
            "black" => Some(Self::Black),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Material {
    #[default]
    Mica,
    MicaAlt,
    Acrylic,
    Solid,
}

impl Material {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Mica => "mica",
            Self::MicaAlt => "mica_alt",
            Self::Acrylic => "acrylic",
            Self::Solid => "solid",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "mica" => Some(Self::Mica),
            "mica_alt" => Some(Self::MicaAlt),
            "acrylic" => Some(Self::Acrylic),
            "solid" => Some(Self::Solid),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BackgroundTint {
    #[default]
    Default,
    Accent,
    Paper,
    White,
    Color(u32),
}

impl BackgroundTint {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "default" => Some(Self::Default),
            "accent" => Some(Self::Accent),
            "paper" => Some(Self::Paper),
            "white" => Some(Self::White),
            _ => parse_rgb(text).map(Self::Color),
        }
    }

    pub(crate) fn storage(self) -> String {
        match self {
            Self::Default => "default".to_string(),
            Self::Accent => "accent".to_string(),
            Self::Paper => "paper".to_string(),
            Self::White => "white".to_string(),
            Self::Color(rgb) => format_rgb(rgb),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub dark: DarkStyle,
    pub material: Material,
    pub tint: BackgroundTint,
    pub accent_rgb: Option<u32>,
    pub image: Option<PathBuf>,
    pub image_opacity: u8,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            dark: DarkStyle::default(),
            material: Material::default(),
            tint: BackgroundTint::default(),
            accent_rgb: None,
            image: None,
            image_opacity: DEFAULT_IMAGE_OPACITY,
        }
    }
}

impl Look {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if let BackgroundTint::Color(rgb) = self.tint {
            validate_rgb(rgb, "look.tint")?;
        }
        if let Some(rgb) = self.accent_rgb {
            validate_rgb(rgb, "look.accent_rgb")?;
        }
        if self.image_opacity > 100 {
            return Err("配置 look.image_opacity 必须在 0-100".to_string());
        }
        if let Some(image) = &self.image {
            if !is_local_absolute_path(image) {
                return Err("配置 look.image 必须是本地绝对路径".to_string());
            }
        }
        Ok(())
    }
}

pub(crate) fn parse_rgb(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' {
        return None;
    }
    let mut rgb = 0u32;
    for byte in &bytes[1..] {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return None,
        };
        rgb = (rgb << 4) | u32::from(digit);
    }
    Some(rgb)
}

pub(crate) fn format_rgb(rgb: u32) -> String {
    format!("#{rgb:06X}")
}

fn validate_rgb(rgb: u32, field: &str) -> Result<(), String> {
    if rgb > 0x00FF_FFFF {
        return Err(format!("配置 {field} 颜色必须是 24 位 RGB"));
    }
    Ok(())
}

pub(crate) fn is_local_absolute_path(path: &Path) -> bool {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.is_empty() || raw.contains(&0) {
        return false;
    }
    let text = String::from_utf8_lossy(raw);
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("//") || lower.starts_with(r"\\") {
        return false;
    }
    if lower.starts_with(r"\??\") || lower.starts_with(r"\device\") {
        return false;
    }
    if lower.starts_with("/dev/") {
        return false;
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return matches!(bytes[2], b'\\' | b'/');
    }
    !cfg!(windows) && bytes.first() == Some(&b'/')
}
