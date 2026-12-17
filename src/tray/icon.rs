//! Tray icon generation — pure pixel manipulation, no font/cairo deps.
//!
//! The icon is a dark rounded tile with a 2×2 grid of "desktops"; the accent
//! hue is derived from the current menu-bar label, so the icon subtly changes
//! as you move between named desktops. The *name* itself lives in the menu
//! items and tooltip (where emoji render natively).

/// A raw RGBA icon (bytes are native-endian 0xAARRGGBB → memory B,G,R,A).
pub struct RgbaIcon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RgbaIcon {
    pub fn as_slice(&self) -> &[u8] {
        &self.rgba
    }
    /// D-Bus `a(iiay)` pixmap entry: (width, height, data) where data is
    /// ARGB32 in **network byte order** (per pixel: A, R, G, B).
    pub fn dbus_pixmap(&self) -> (i32, i32, Vec<u8>) {
        let mut argb_be = Vec::with_capacity(self.rgba.len());
        for chunk in self.rgba.chunks_exact(4) {
            // chunk = [B, G, R, A] (native 0xAARRGGBB little-endian)
            // network order = [A, R, G, B]
            argb_be.extend_from_slice(&[chunk[3], chunk[2], chunk[1], chunk[0]]);
        }
        (self.width as i32, self.height as i32, argb_be)
    }
    pub fn set_pixel(&mut self, x: u32, y: u32, argb: u32) {
        if x >= self.width || y >= self.height {
            return;
        }
        let i = ((y * self.width + x) * 4) as usize;
        self.rgba[i] = (argb & 0xFF) as u8; // B
        self.rgba[i + 1] = ((argb >> 8) & 0xFF) as u8; // G
        self.rgba[i + 2] = ((argb >> 16) & 0xFF) as u8; // R
        self.rgba[i + 3] = ((argb >> 24) & 0xFF) as u8; // A
    }
    pub fn get_pixel(&self, x: u32, y: u32) -> u32 {
        let i = ((y * self.width + x) * 4) as usize;
        (self.rgba[i] as u32)
            | ((self.rgba[i + 1] as u32) << 8)
            | ((self.rgba[i + 2] as u32) << 16)
            | ((self.rgba[i + 3] as u32) << 24)
    }
}

fn fnv1a(s: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    h
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    // h in [0,360)
    let c = v * s;
    let hp = (h % 360.0) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r1, g1, b1) = if hp < 1.0 {
        (c, x, 0.0)
    } else if hp < 2.0 {
        (x, c, 0.0)
    } else if hp < 3.0 {
        (0.0, c, x)
    } else if hp < 4.0 {
        (0.0, x, c)
    } else if hp < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = v - c;
    (
        ((r1 + m) * 255.0).round() as u8,
        ((g1 + m) * 255.0).round() as u8,
        ((b1 + m) * 255.0).round() as u8,
    )
}

fn argb(a: u8, r: u8, g: u8, b: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

fn in_rounded_rect(x: u32, y: u32, w: u32, h: u32, radius: u32) -> bool {
    if x >= w || y >= h {
        return false;
    }
    let r = radius as i64;
    let (x, y, w, h) = (x as i64, y as i64, w as i64, h as i64);
    // Flat bands (edges between corners) are always inside.
    if x >= r && x < w - r {
        return true;
    }
    if y >= r && y < h - r {
        return true;
    }
    // Corner region: distance to the nearest corner centre.
    let cx = if x < r { r } else { w - r - 1 };
    let cy = if y < r { r } else { h - r - 1 };
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}

/// Render the DeskNamer tray icon for `label` at `size` px (square).
pub fn render_tile_icon(label: &str, size: u32) -> RgbaIcon {
    let size = size.max(8);
    let mut icon = RgbaIcon { width: size, height: size, rgba: vec![0; (size * size * 4) as usize] };

    // hue from label (deterministic), fallback grey-blue
    let hue = if label.trim().is_empty() { 215.0 } else { (fnv1a(label) % 360) as f32 };
    let (ar, ag, ab) = hsv_to_rgb(hue, 0.75, 0.95);

    let radius = (size / 5).max(2);
    let bg = argb(255, 0x26, 0x26, 0x2E);
    for y in 0..size {
        for x in 0..size {
            if in_rounded_rect(x, y, size, size, radius) {
                icon.set_pixel(x, y, bg);
            }
        }
    }

    // 2×2 grid of "desktops": top-left accented, others muted.
    let pad = (size / 6).max(1);
    let gap = (size / 10).max(1);
    let cell = (size - 2 * pad - gap) / 2;
    if cell >= 2 {
        let muted = argb(255, 0x8A, 0x8A, 0x99);
        let accent = argb(255, ar, ag, ab);
        let cells = [
            (pad, pad, accent),
            (pad + cell + gap, pad, muted),
            (pad, pad + cell + gap, muted),
            (pad + cell + gap, pad + cell + gap, accent),
        ];
        for (cx, cy, color) in cells {
            for y in cy..(cy + cell).min(size) {
                for x in cx..(cx + cell).min(size) {
                    icon.set_pixel(x, y, color);
                }
            }
        }
    }
    icon
}

/// Write a macOS `.iconset` (the PNG set `iconutil` consumes to build .icns).
///
/// Filenames follow Apple's iconset conventions:
/// `icon_16x16.png`, `icon_16x16@2x.png` (32px), `icon_32x32.png`, …,
/// `icon_512x512@2x.png` (1024px). Returns the written paths.
pub fn write_iconset(dir: &std::path::Path, label: &str) -> std::io::Result<Vec<std::path::PathBuf>> {
    use image::{ColorType, ImageReader};
    use std::io::Write;

    let specs: &[(&str, u32)] = &[
        ("icon_16x16.png", 16),
        ("icon_16x16@2x.png", 32),
        ("icon_32x32.png", 32),
        ("icon_32x32@2x.png", 64),
        ("icon_128x128.png", 128),
        ("icon_128x128@2x.png", 256),
        ("icon_256x256.png", 256),
        ("icon_256x256@2x.png", 512),
        ("icon_512x512.png", 512),
        ("icon_512x512@2x.png", 1024),
    ];
    std::fs::create_dir_all(dir)?;
    let mut written = Vec::new();
    for (name, size) in specs {
        let icon = render_tile_icon(label, *size);
        // render_tile_icon is native 0xAARRGGBB (memory B,G,R,A); PNG wants R,G,B,A.
        let mut rgba = Vec::with_capacity(icon.rgba.len());
        for px in icon.rgba.chunks_exact(4) {
            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        let path = dir.join(name);
        let mut file = std::fs::File::create(&path)?;
        let encoder = image::codecs::png::PngEncoder::new(&mut file);
        image::ImageEncoder::write_image(
            encoder,
            &rgba,
            *size,
            *size,
            ColorType::Rgba8.into(),
        )
        .map_err(|e| std::io::Error::other(format!("png encode {}: {}", name, e)))?;
        written.push(path);
    }
    // sanity: every file is a valid PNG of the expected size
    for (name, size) in specs {
        let path = dir.join(name);
        let reader = ImageReader::open(&path)?.with_guessed_format()?;
        let dims = reader.decode().map(|img| (img.width(), img.height()))
            .map_err(|e| std::io::Error::other(format!("png decode {}: {}", name, e)))?;
        debug_assert_eq!(dims, (*size, *size));
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_dimensions_and_transparency() {
        let icon = render_tile_icon("📬 Email", 22);
        assert_eq!((icon.width, icon.height), (22, 22));
        assert_eq!(icon.rgba.len(), 22 * 22 * 4);
        // corners are transparent (outside the rounded rect)
        assert_eq!(icon.get_pixel(0, 0) >> 24, 0);
        // center is opaque
        assert_eq!(icon.get_pixel(11, 11) >> 24, 255);
    }

    #[test]
    fn deterministic_and_label_sensitive() {
        let a = render_tile_icon("📬 Email", 22);
        let b = render_tile_icon("📬 Email", 22);
        let c = render_tile_icon("💻 Coding", 22);
        assert_eq!(a.rgba, b.rgba);
        assert_ne!(a.rgba, c.rgba); // different hue → different pixels
    }

    #[test]
    fn dbus_pixmap_shape() {
        let icon = render_tile_icon("x", 22);
        let (w, h, data) = icon.dbus_pixmap();
        assert_eq!((w, h), (22, 22));
        assert_eq!(data.len(), 22 * 22 * 4);
        // network byte order: per pixel A,R,G,B
        let native = icon.get_pixel(11, 11); // 0xAARRGGBB
        let a = ((native >> 24) & 0xFF) as u8;
        let r = ((native >> 16) & 0xFF) as u8;
        let g = ((native >> 8) & 0xFF) as u8;
        let b = (native & 0xFF) as u8;
        let i = (11 * 22 + 11) * 4;
        assert_eq!(&data[i..i + 4], &[a, r, g, b]);
    }

    #[test]
    fn small_sizes_do_not_panic() {
        let _ = render_tile_icon("tiny", 8);
        let _ = render_tile_icon("", 1); // clamped to 8
    }

    #[test]
    fn iconset_writes_valid_pngs() {
        let dir = std::env::temp_dir().join(format!("desknamer-iconset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = write_iconset(&dir, "DeskNamer").unwrap();
        assert_eq!(files.len(), 10);
        // PNG magic
        for f in &files {
            let bytes = std::fs::read(f).unwrap();
            assert_eq!(&bytes[..4], &[0x89, b'P', b'N', b'G'], "{} is not a PNG", f.display());
        }
        assert!(dir.join("icon_16x16.png").exists());
        assert!(dir.join("icon_512x512@2x.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
