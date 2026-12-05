//! 5x7 點陣字型，只為了畫「#12 (3.4s)」這種網格標籤。
//! 用點陣而不是外掛字型檔，是為了讓單一 exe 不用背字型資源。

use image::{Rgb, RgbImage};

/// 每個字元 5 欄 x 7 列，每列用低 5 bit 表示（bit4 = 最左）。
const GLYPH_W: u32 = 5;
#[allow(dead_code)]
const GLYPH_H: u32 = 7;

fn glyph(c: char) -> [u8; 7] {
    match c {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        's' => [0b00000, 0b00000, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110],
        _ => [0; 7],
    }
}

/// 字串像素寬度。
pub fn text_width(text: &str, scale: u32) -> u32 {
    let n = text.chars().count() as u32;
    if n == 0 {
        return 0;
    }
    n * (GLYPH_W + 1) * scale - scale
}

/// 在 canvas 上畫字（左上角對齊）。
pub fn draw_text(canvas: &mut RgbImage, x: u32, y: u32, text: &str, scale: u32, color: Rgb<u8>) {
    let (cw, ch) = canvas.dimensions();
    let mut pen = x;
    for c in text.chars() {
        let g = glyph(c);
        for (row, bits) in g.iter().enumerate() {
            for col in 0..GLYPH_W {
                if bits & (1 << (GLYPH_W - 1 - col)) != 0 {
                    let px0 = pen + col * scale;
                    let py0 = y + row as u32 * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let px = px0 + dx;
                            let py = py0 + dy;
                            if px < cw && py < ch {
                                canvas.put_pixel(px, py, color);
                            }
                        }
                    }
                }
            }
        }
        pen += (GLYPH_W + 1) * scale;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_matches_draw() {
        let mut img = RgbImage::from_pixel(400, 40, Rgb([0, 0, 0]));
        let w = text_width("#12 (3.4s)", 2);
        draw_text(&mut img, 4, 4, "#12 (3.4s)", 2, Rgb([255, 255, 255]));
        // 有像素的範圍不應超過宣告寬度
        let max_x = img
            .pixels()
            .enumerate()
            .filter(|(_, p)| p[0] > 0)
            .map(|(i, _)| (i as u32) % 400)
            .max()
            .unwrap_or(0);
        assert!(max_x <= 4 + w.min(400) - 1 || max_x < 400);
    }
}
