//! Local wallpaper reads never need an account, a gateway or a network request.
use gpui_kit::{size, DevicePixels};
use std::fs;
use std::path::Path;
use um_desktop::app::theme::backdrop;

#[test]
fn a_local_wallpaper_decodes_for_gpui_without_rewriting_the_file() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["示例.png", "示例.jpg", "示例.webp"] {
        let path = temp.path().join(name);
        image::RgbImage::from_pixel(3, 2, image::Rgb([220, 30, 11]))
            .save(&path)
            .unwrap();
        let before = fs::read(&path).unwrap();
        let picture = backdrop::read(&path).unwrap();
        assert_eq!(picture.size(0), size(DevicePixels(3), DevicePixels(2)));
        if name.ends_with(".png") {
            assert_eq!(&picture.as_bytes(0).unwrap()[..4], &[11, 30, 220, 255]);
        }
        assert_eq!(fs::read(path).unwrap(), before);
    }
}

fn rejected(path: &Path) -> String {
    let Err(message) = backdrop::read(path) else {
        panic!("unexpectedly accepted a bad image")
    };
    assert!(!message.contains("PRIVATE"));
    assert!(!message.is_empty());
    message
}

#[test]
fn missing_invalid_and_too_large_wallpapers_have_distinct_recoverable_errors() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("PRIVATE.png");
    let missing = rejected(&path);
    fs::write(&path, b"not a picture").unwrap();
    let invalid = rejected(&path);
    assert_ne!(invalid, missing);
    fs::File::create(&path)
        .unwrap()
        .set_len(33 * 1024 * 1024)
        .unwrap();
    let large = rejected(&path);
    assert_ne!(large, invalid);
    assert_ne!(large, missing);
    assert_ne!(rejected(temp.path()), missing);
    assert_ne!(
        rejected(Path::new("https://example.invalid/PRIVATE.png")),
        missing
    );
    assert_ne!(rejected(Path::new("PRIVATE.png")), missing);
}

#[test]
fn the_decoder_refuses_extreme_dimensions_even_for_small_encoded_files() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("PRIVATE.png");
    image::RgbImage::new(20000, 2).save(&path).unwrap();
    assert!(rejected(&path).contains("尺寸"));
}
