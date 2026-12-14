//! Keep the application artwork when marking a gateway or login problem.
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, SetDIBits, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, DIB_RGB_COLORS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, GetIconInfo, HICON, ICONINFO,
};

pub(super) struct Badge(pub HICON);

impl Drop for Badge {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

impl Badge {
    pub fn new(app: HICON) -> Option<Self> {
        // GetIconInfo gives us private copies. LoadIconW's shared app icon
        // remains untouched. A failed overlay must never replace the app icon.
        unsafe {
            let mut info = ICONINFO::default();
            GetIconInfo(app, &mut info).ok()?;
            let dc = GetDC(None);
            let badge = (|| {
                let mut bitmap = BITMAP::default();
                let size = size_of::<BITMAP>() as i32;
                if dc.0.is_null()
                    || GetObjectW(info.hbmColor.into(), size, Some((&raw mut bitmap).cast()))
                        != size
                {
                    return None;
                }
                let side = bitmap.bmWidth;
                if bitmap.bmHeight != side || !(16..=256).contains(&side) {
                    return None;
                }
                let mut header = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: side,
                        biHeight: -side,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut pixels = vec![0u32; (side * side) as usize];
                if GetDIBits(
                    dc,
                    info.hbmColor,
                    0,
                    side as u32,
                    Some(pixels.as_mut_ptr().cast()),
                    &mut header,
                    DIB_RGB_COLORS,
                ) != side
                {
                    return None;
                }
                add_mark(&mut pixels, side);
                if SetDIBits(
                    Some(dc),
                    info.hbmColor,
                    0,
                    side as u32,
                    pixels.as_ptr().cast(),
                    &header,
                    DIB_RGB_COLORS,
                ) != side
                {
                    return None;
                }
                CreateIconIndirect(&info).ok().map(Self)
            })();
            if !dc.0.is_null() {
                let _ = ReleaseDC(None, dc);
            }
            let _ = DeleteObject(info.hbmMask.into());
            let _ = DeleteObject(info.hbmColor.into());
            badge
        }
    }
}

fn add_mark(pixels: &mut [u32], side: i32) {
    // A small amber badge with a dark border and exclamation mark stays
    // distinguishable at the shell's small icon size and in high contrast.
    let r = (side * 21 / 100).max(3);
    let center = side - r - 1;
    let stroke = (r / 5).max(1);
    for y in -r..=r {
        for x in -r..=r {
            let d = x * x + y * y;
            if d > r * r {
                continue;
            }
            let ink = d > (r - stroke).pow(2)
                || (x.abs() < stroke && ((-r / 2..=0).contains(&y) || (y - r / 2).abs() < stroke));
            pixels[((center + y) * side + center + x) as usize] =
                if ink { 0xff241b0b } else { 0xffffc34d };
        }
    }
}

#[test]
fn badge_preserves_the_original_artwork_outside_the_lower_corner() {
    for n in [16, 24, 32, 48, 64] {
        let mut pixels = vec![0xff123456; n * n];
        add_mark(&mut pixels, n as i32);
        assert!(pixels[..n * n / 2].iter().all(|&p| p == 0xff123456));
        assert!(pixels
            .chunks_exact(n)
            .all(|row| row[..n / 2].iter().all(|&p| p == 0xff123456)));
        assert!(pixels.contains(&0xffffc34d));
        assert!(pixels.contains(&0xff241b0b));
    }
}
