//! Decode one local, static wallpaper on a background executor. This path is
//! separate from the HTTP/asset image resolver and never writes to the source.
use std::fs::File;
use std::io::{self, Cursor, Read};
use std::path::Path;
use std::sync::Arc;

use gpui_kit::RenderImage;
use image::{DynamicImage, Frame, ImageDecoder as _, ImageFormat, ImageReader, Limits};

const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_EDGE: u32 = 16_384;
const MAX_PIXELS: u64 = 36_000_000;
const SIZE_ERROR: &str = "图片尺寸过大，请选择不超过 3600 万像素、单边不超过 16384 像素的图片。";
const FILE_ERROR: &str = "图片超过 32 MB，请选择更小的文件。";

fn file_error(error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "找不到这张图片，请重新选择。".into(),
        io::ErrorKind::PermissionDenied => "无法访问这张图片，请检查读取权限。".into(),
        _ => "图片读取失败，请重试或换一张图片。".into(),
    }
}

fn decode_error(error: image::ImageError) -> String {
    match error {
        image::ImageError::Limits(_) => SIZE_ERROR.into(),
        _ => "图片损坏或格式不受支持，请选择 PNG、JPEG 或 WebP 文件。".into(),
    }
}

/// The preferences file can be edited outside the application. Do not let a
/// saved relative path resolve against the process directory or a network host.
fn local_file(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    }
    #[cfg(not(windows))]
    {
        !path.as_os_str().as_encoded_bytes().starts_with(b"//")
    }
}

pub fn read(path: &Path) -> Result<Arc<RenderImage>, String> {
    if !local_file(path) {
        return Err("请选择本机上的图片文件。".into());
    }
    let metadata = path.symlink_metadata().map_err(file_error)?;
    if !metadata.is_file() {
        return Err("请选择图片文件，不能使用文件夹或链接。".into());
    }
    if metadata.len() > MAX_FILE {
        return Err(FILE_ERROR.into());
    }
    // Bound the read itself in case the file grows after the metadata check.
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(file_error)?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(file_error)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(FILE_ERROR.into());
    }
    let format = image::guess_format(&bytes).map_err(decode_error)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err("请选择 PNG、JPEG 或 WebP 图片。".into());
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(decode_error)?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(SIZE_ERROR.into());
    }
    let orientation = decoder.orientation().map_err(decode_error)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    picture.apply_orientation(orientation);
    if picture.width() > 3840 || picture.height() > 3840 {
        picture = picture.thumbnail(3840, 3840);
    }
    // GPUI's atlas expects BGRA bytes, including for a still frame.
    let mut buffer = picture.into_rgba8();
    for pixel in buffer.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}
