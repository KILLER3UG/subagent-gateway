//! The app icon: the tray's diamond brand mark on a dark rounded tile, drawn in
//! code at whatever size Windows asks for, so it stays crisp at every scale and
//! needs no image file or resource compiler.

const TILE: [u8; 3] = [24, 24, 27];
const MARK: [u8; 3] = [147, 197, 253];

/// RGBA pixels of a `size` x `size` icon.
pub fn rgba(size: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4; // 4x4 supersampling per pixel for smooth edges
    let s = size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let (mut tile, mut mark) = (0u32, 0u32);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    // Sample point relative to the centre, in units of the icon's size.
                    let x = (px as f32 + (sx as f32 + 0.5) / SAMPLES as f32) / s - 0.5;
                    let y = (py as f32 + (sy as f32 + 0.5) / SAMPLES as f32) / s - 0.5;
                    if in_rounded_square(x, y, 0.47, 0.11) {
                        tile += 1;
                        if in_mark(x, y) {
                            mark += 1;
                        }
                    }
                }
            }
            let total = (SAMPLES * SAMPLES) as f32;
            let alpha = tile as f32 / total;
            let mix = if tile == 0 { 0.0 } else { mark as f32 / tile as f32 };
            for channel in 0..3 {
                let c = TILE[channel] as f32 * (1.0 - mix) + MARK[channel] as f32 * mix;
                out.push(c.round() as u8);
            }
            out.push((alpha * 255.0).round() as u8);
        }
    }
    out
}

/// A square of half-side `half` with corners rounded by `radius`.
fn in_rounded_square(x: f32, y: f32, half: f32, radius: f32) -> bool {
    let dx = (x.abs() - (half - radius)).max(0.0);
    let dy = (y.abs() - (half - radius)).max(0.0);
    x.abs() <= half && y.abs() <= half && dx * dx + dy * dy <= radius * radius
}

/// The mark: a diamond outline with a solid diamond core, like the tray icon.
fn in_mark(x: f32, y: f32) -> bool {
    let d = x.abs() + y.abs(); // distance in the diamond's own (L1) metric
    (0.25..=0.33).contains(&d) || d <= 0.11
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(icon: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [icon[i], icon[i + 1], icon[i + 2], icon[i + 3]]
    }

    #[test]
    fn draws_tile_mark_and_transparent_corners() {
        let size = 64;
        let icon = rgba(size);
        assert_eq!(icon.len(), (size * size * 4) as usize);
        assert_eq!(pixel(&icon, size, 0, 0)[3], 0, "corner outside the rounded tile");
        assert_eq!(pixel(&icon, size, 32, 32), [MARK[0], MARK[1], MARK[2], 255], "solid core");
        assert_eq!(pixel(&icon, size, 32, 20), [TILE[0], TILE[1], TILE[2], 255], "gap between core and ring");
        assert_eq!(pixel(&icon, size, 32, 13), [MARK[0], MARK[1], MARK[2], 255], "outer ring");
    }
}
