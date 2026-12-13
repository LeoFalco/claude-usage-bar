//! Tray icon for Windows and Linux, where the tray shows an image, not text: the highest usage
//! drawn as digits. macOS shows the text title instead.

use crate::usage::{level, Level};
use tauri::image::Image;

const SIZE: u32 = 32;

/// The icon for the highest usage, "!" when the last reading failed with nothing to show.
pub fn image(top: Option<i64>, failed: bool) -> Image<'static> {
    let digits = match (failed, top) {
        (true, _) => "!".to_string(),
        (_, Some(p)) => p.min(999).to_string(),
        (_, None) => "-".to_string(),
    };
    Image::new_owned(render(&digits, color(top, failed)), SIZE, SIZE)
}

/// 3x5 pixel glyphs, one row per string, '#' lit.
fn glyph(c: char) -> [&'static str; 5] {
    match c {
        '0' => ["###", "#.#", "#.#", "#.#", "###"],
        '1' => [".#.", "##.", ".#.", ".#.", "###"],
        '2' => ["###", "..#", "###", "#..", "###"],
        '3' => ["###", "..#", "###", "..#", "###"],
        '4' => ["#.#", "#.#", "###", "..#", "..#"],
        '5' => ["###", "#..", "###", "..#", "###"],
        '6' => ["###", "#..", "###", "#.#", "###"],
        '7' => ["###", "..#", "..#", "..#", "..#"],
        '8' => ["###", "#.#", "###", "#.#", "###"],
        '9' => ["###", "#.#", "###", "..#", "###"],
        '!' => [".#.", ".#.", ".#.", "...", ".#."],
        _ => ["...", "...", "###", "...", "..."], // '-' and anything else
    }
}

/// White below 50%, then yellow from 50%, then the panel's orange and red steps, like the old Windows app.
fn color(percent: Option<i64>, error: bool) -> [u8; 4] {
    let level = percent.and_then(|p| level(p as f64));
    match (error, level, percent) {
        (true, _, _) | (_, Some(Level::High), _) => [0xff, 0x45, 0x3a, 0xff],
        (_, Some(Level::Warn), _) => [0xff, 0x9f, 0x0a, 0xff],
        (_, _, Some(p)) if p >= 50 => [0xff, 0xd6, 0x0a, 0xff],
        _ => [0xff, 0xff, 0xff, 0xff],
    }
}

/// RGBA pixels of a SIZE x SIZE icon: the text centered, each glyph pixel scaled up, with a dark
/// outline so it reads on light and dark panels alike.
fn render(text: &str, rgba: [u8; 4]) -> Vec<u8> {
    let chars: Vec<char> = text.chars().take(3).collect();
    let n = chars.len().max(1) as u32;
    // Widest scale that fits: n glyphs of 3 columns plus 1-column gaps, inside a 1px outline.
    let scale = ((SIZE - 2) / (4 * n - 1)).clamp(1, 5);
    let (width, height) = ((4 * n - 1) * scale, 5 * scale);
    let (x0, y0) = ((SIZE - width) / 2, (SIZE - height) / 2);
    let mut lit = vec![false; (SIZE * SIZE) as usize];
    for (i, c) in chars.iter().enumerate() {
        for (row, line) in glyph(*c).iter().enumerate() {
            for (col, px) in line.chars().enumerate() {
                if px != '#' {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = x0 + (i as u32 * 4 + col as u32) * scale + dx;
                        let y = y0 + row as u32 * scale + dy;
                        lit[(y * SIZE + x) as usize] = true;
                    }
                }
            }
        }
    }
    let mut out = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE as i32 {
        for x in 0..SIZE as i32 {
            let at = |x: i32, y: i32| x >= 0 && y >= 0 && x < SIZE as i32 && y < SIZE as i32 && lit[(y as u32 * SIZE + x as u32) as usize];
            let px = if at(x, y) {
                rgba
            } else if (-1..=1).any(|dy| (-1..=1).any(|dx| at(x + dx, y + dy))) {
                [0, 0, 0, 0xc0]
            } else {
                continue;
            };
            let i = ((y as u32 * SIZE + x as u32) * 4) as usize;
            out[i..i + 4].copy_from_slice(&px);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit_count(pixels: &[u8], rgba: [u8; 4]) -> usize {
        pixels.chunks(4).filter(|p| *p == rgba).count()
    }

    #[test]
    fn draws_digits_inside_the_icon() {
        let white = color(Some(10), false);
        let one = render("1", white);
        assert_eq!(one.len(), (SIZE * SIZE * 4) as usize);
        // "1" has 8 lit cells; at scale 5 that is 8 * 25 pixels.
        assert_eq!(lit_count(&one, white), 8 * 25);
        // Three digits still fit (no panic on index) and draw something.
        assert!(lit_count(&render("100", white), white) > 0);
    }

    #[test]
    fn colors_by_threshold() {
        assert_eq!(color(Some(49), false), [0xff, 0xff, 0xff, 0xff]);
        assert_eq!(color(Some(50), false)[2], 0x0a);
        assert_eq!(color(Some(70), false)[1], 0x9f);
        assert_eq!(color(Some(95), false), color(None, true));
    }
}
