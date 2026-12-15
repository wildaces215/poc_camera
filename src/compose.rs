//! Screen + camera compositing: burns a rounded picture-in-picture webcam tile
//! into a copy of the screen frame, entirely in CPU memory.
//!
//! Cost at 1080p30: one 8.3 MiB memcpy plus a ~0.4 MP overlay blit per frame,
//! which is a few milliseconds — comfortably cheaper than a second full-size
//! buffer and far cheaper than doing the same work in ffmpeg with two pipes.

use crate::capture::Image;
use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [
        Corner::TopRight,
        Corner::BottomRight,
        Corner::BottomLeft,
        Corner::TopLeft,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Corner::TopLeft => "Top left",
            Corner::TopRight => "Top right",
            Corner::BottomLeft => "Bottom left",
            Corner::BottomRight => "Bottom right",
        }
    }
}

/// Geometry of the PiP tile inside a frame, shared by the live preview overlay
/// and the recorder so what you see is what gets written.
pub struct PipRect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub radius: usize,
}

pub fn pip_rect(out_w: usize, out_h: usize, cam_w: usize, cam_h: usize, frac: f32, corner: Corner) -> PipRect {
    let frac = frac.clamp(0.10, 0.60);
    let margin = (out_w as f32 * 0.022).round().max(10.0) as usize;

    let mut w = (out_w as f32 * frac).round() as usize;
    let aspect = if cam_h == 0 { 0.75 } else { cam_w as f32 / cam_h as f32 };
    let mut h = (w as f32 / aspect.max(0.1)).round() as usize;

    // Keep the tile comfortably inside the frame.
    let max_h = out_h.saturating_sub(margin * 2).max(1);
    if h > max_h {
        h = max_h;
        w = (h as f32 * aspect).round() as usize;
    }

    let x = match corner {
        Corner::TopLeft | Corner::BottomLeft => margin,
        Corner::TopRight | Corner::BottomRight => out_w.saturating_sub(w + margin),
    };
    let y = match corner {
        Corner::TopLeft | Corner::TopRight => margin,
        Corner::BottomLeft | Corner::BottomRight => out_h.saturating_sub(h + margin),
    };

    PipRect {
        x,
        y,
        w: w.max(1),
        h: h.max(1),
        radius: ((w as f32 * 0.055).round() as usize).max(6),
    }
}

/// Composite `cam` into a copy of `screen`, writing the result into `out`.
pub fn composite(screen: &Image, cam: &Image, frac: f32, corner: Corner, out: &mut Vec<u8>) {
    let (w, h) = (screen.width, screen.height);
    out.clear();
    out.extend_from_slice(&screen.bgra);
    if cam.is_empty() || w == 0 || h == 0 {
        return;
    }

    let r = pip_rect(w, h, cam.width, cam.height, frac, corner);
    blit_rounded(cam, out, w, &r);
    draw_border(out, w, h, &r);
}

/// Rounded-corner, nearest-neighbour scaled blit of `src` into the BGRA frame
/// `dst` (which has stride `dst_w * 4`).
fn blit_rounded(src: &Image, dst: &mut [u8], dst_w: usize, r: &PipRect) {
    let radius = r.radius.min(r.w / 2).min(r.h / 2);
    let radius2 = (radius * radius) as isize;

    for dy in 0..r.h {
        let y = r.y + dy;
        if y >= dst.len() / 4 / dst_w.max(1) {
            break;
        }
        // Vertical source row, clamped.
        let sy = (dy * src.height / r.h).min(src.height - 1);

        for dx in 0..r.w {
            if inside_corner_cut(dx, dy, r.w, r.h, radius, radius2) {
                continue;
            }
            let x = r.x + dx;
            if x >= dst_w {
                break;
            }
            let sx = (dx * src.width / r.w).min(src.width - 1);

            let si = (sy * src.width + sx) * 4;
            let di = (y * dst_w + x) * 4;
            // 2x2 average would be nicer; nearest keeps this branch-free and fast.
            dst[di..di + 4].copy_from_slice(&src.bgra[si..si + 4]);
        }
    }
}

/// True when the pixel falls outside the rounded corner of the tile.
fn inside_corner_cut(dx: usize, dy: usize, w: usize, h: usize, radius: usize, radius2: isize) -> bool {
    if radius == 0 {
        return false;
    }
    let (cx, cy) = if dx < radius && dy < radius {
        (radius as isize - dx as isize, radius as isize - dy as isize)
    } else if dx >= w - radius && dy < radius {
        (dx as isize - (w - radius) as isize, radius as isize - dy as isize)
    } else if dx < radius && dy >= h - radius {
        (radius as isize - dx as isize, dy as isize - (h - radius) as isize)
    } else if dx >= w - radius && dy >= h - radius {
        (
            dx as isize - (w - radius) as isize,
            dy as isize - (h - radius) as isize,
        )
    } else {
        return false;
    };
    cx * cx + cy * cy > radius2
}

/// One-pixel accent stroke so the tile reads as a deliberate overlay.
fn draw_border(dst: &mut [u8], w: usize, h: usize, r: &PipRect) {
    let c = theme::ACCENT;
    let (b, g, rr) = (c.b(), c.g(), c.r());
    let thickness = 2usize;

    for t in 0..thickness {
        let (x0, x1) = (r.x + t, r.x + r.w - 1 - t);
        let (y0, y1) = (r.y + t, r.y + r.h - 1 - t);
        for x in x0..=x1 {
            for y in [y0, y1] {
                set_px(dst, w, h, x, y, b, g, rr);
            }
        }
        for y in y0..=y1 {
            for x in [x0, x1] {
                set_px(dst, w, h, x, y, b, g, rr);
            }
        }
    }
}

fn set_px(dst: &mut [u8], w: usize, h: usize, x: usize, y: usize, b: u8, g: u8, r: u8) {
    if x >= w || y >= h {
        return;
    }
    let i = (y * w + x) * 4;
    if i + 3 < dst.len() {
        dst[i] = b;
        dst[i + 1] = g;
        dst[i + 2] = r;
        dst[i + 3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, b: u8, g: u8, r: u8) -> Image {
        let mut img = Image::new(w, h);
        for px in img.bgra.chunks_exact_mut(4) {
            px[0] = b;
            px[1] = g;
            px[2] = r;
            px[3] = 255;
        }
        img
    }

    fn pixel(buf: &[u8], w: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * w + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn pip_lands_in_requested_corner() {
        let screen = solid(640, 360, 0, 0, 0);
        let cam = solid(64, 48, 255, 255, 255);
        let mut out = Vec::new();

        for corner in Corner::ALL {
            composite(&screen, &cam, 0.25, corner, &mut out);
            let r = pip_rect(640, 360, 64, 48, 0.25, corner);

            // Centre of the tile is camera white.
            let mid = pixel(&out, 640, r.x + r.w / 2, r.y + r.h / 2);
            assert_eq!(mid[..3], [255, 255, 255], "{corner:?} centre not camera");

            // A pixel far from the tile stays screen black.
            let far_x = if r.x < 320 { 639 } else { 0 };
            let far_y = if r.y < 180 { 359 } else { 0 };
            assert_eq!(pixel(&out, 640, far_x, far_y)[..3], [0, 0, 0], "{corner:?} overwrote screen");
        }
    }

    #[test]
    fn tile_stays_inside_frame_and_keeps_aspect() {
        let (cam_w, cam_h) = (1280usize, 720usize);
        let expected = cam_w as f32 / cam_h as f32;
        for frac in [0.10, 0.24, 0.45, 0.90] {
            for corner in Corner::ALL {
                let r = pip_rect(1280, 720, cam_w, cam_h, frac, corner);
                assert!(r.x + r.w <= 1280, "tile overflows horizontally ({corner:?})");
                assert!(r.y + r.h <= 720, "tile overflows vertically ({corner:?})");
                let aspect = r.w as f32 / r.h as f32;
                assert!(
                    (aspect - expected).abs() < 0.05,
                    "aspect drifted at frac {frac}: {aspect} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn composite_without_camera_returns_screen_copy() {
        let screen = solid(32, 32, 10, 20, 30);
        let empty = Image::new(0, 0);
        let mut out = Vec::new();
        composite(&screen, &empty, 0.25, Corner::TopLeft, &mut out);
        assert_eq!(out.len(), 32 * 32 * 4);
        assert_eq!(pixel(&out, 32, 5, 5)[..3], [10, 20, 30]);
    }

    #[test]
    fn resize_is_exact_for_target_size() {
        let img = solid(100, 50, 1, 2, 3);
        let r = img.resized(40, 20);
        assert_eq!((r.width, r.height), (40, 20));
        assert_eq!(r.bgra.len(), 40 * 20 * 4);
    }
}
