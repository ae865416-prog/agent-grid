//! COM / 網格拼圖演算法
//!
//! 規則（實戰驗證版）：
//! 1. 過濾後保留的每一幀依序由左到右、由上到下填入，最後一排留深色空白。
//! 2. 單格寬度：2 欄 = 750px、3 欄 = 500px、4 欄 = 380px
//!    （2 欄總寬 1548px 是「單格夠大又不超過 AI 壓縮上限」的新甜蜜點）。
//! 3. 每格之間 16px 深色邊距（#1C1C1E），左上角紅底白字標籤（#DC2626）。
//! 4. 縮圖一律用 `FilterType::Lanczos3`，文字縮小後筆畫才不會糊掉。
//! 5. 超過單頁格數自動分頁輸出 `{stem}_grid_01.jpg/.png`（JPEG 品質 92 / PNG 無損）。

use image::{imageops, imageops::FilterType, Rgb, RgbImage};

use crate::engine::font::{draw_text, text_width};

/// 縮圖濾鏡。全專案只准用這個：Nearest / Triangle 會把細字糊成一團。
pub const RESIZE_FILTER: FilterType = FilterType::Lanczos3;

/// 格與格之間、以及外框的深色邊距。
pub const GAP: u32 = 16;
/// 每一格縮圖上方額外預留的標題列高度（標籤畫在這裡，不壓到畫面任何像素）。
pub const LABEL_HEIGHT: u32 = 24;
/// 紅底標籤本身的高度。
pub const TAG_HEIGHT: u32 = 18;
/// 標題列純黑 #000000
pub const TITLE_BG: Rgb<u8> = Rgb([0x00, 0x00, 0x00]);
/// 深色底圖 #1C1C1E
pub const BG: Rgb<u8> = Rgb([0x1C, 0x1C, 0x1E]);
/// 標籤實心紅 #DC2626
pub const LABEL_BG: Rgb<u8> = Rgb([0xDC, 0x26, 0x26]);
/// 標籤白字
pub const LABEL_FG: Rgb<u8> = Rgb([0xFF, 0xFF, 0xFF]);
/// JPEG 品質：92 是「檔案還算小、文字邊緣不出現壓縮毛邊」的平衡點。
pub const JPEG_QUALITY: u8 = 92;

/// 單像素灰階色差門檻
pub const GRAY_DIFF_THRESHOLD: u8 = 8;

/// 一個要貼上網格的畫格。
#[derive(Clone)]
pub struct PlacedFrame {
    /// 已做 ROI 裁切的原始解析度圖片
    pub image: RgbImage,
    /// 原始影片時間戳（秒）
    pub time: f64,
    /// 全域編號（1 起算，跨頁連續）
    pub index: usize,
}

/// 2 欄 → 750px；3 欄 → 500px；4 欄 → 380px
pub fn cell_width(cols: u32) -> u32 {
    match cols {
        0..=2 => 750,
        3 => 500,
        _ => 380,
    }
}

/// 依原圖等比例算出單格高度。
pub fn cell_height(cell_w: u32, src_w: u32, src_h: u32) -> u32 {
    if src_w == 0 {
        return cell_w;
    }
    ((cell_w as u64 * src_h as u64) / src_w as u64).max(1) as u32
}

/// 整頁畫布尺寸（含外框邊距與每格上方的標題列）。
pub fn page_size(cols: u32, rows: u32, cell_w: u32, cell_h: u32) -> (u32, u32) {
    (
        cols * cell_w + (cols + 1) * GAP,
        rows * (cell_h + LABEL_HEIGHT) + (rows + 1) * GAP,
    )
}

/// 相鄰兩張的灰階色差 > 8 的像素佔比（百分比 0~100）。
pub fn gray_diff_percent(a: &RgbImage, b: &RgbImage) -> f64 {
    if a.dimensions() != b.dimensions() {
        return 100.0;
    }
    let mut changed: u64 = 0;
    let mut total: u64 = 0;
    for (pa, pb) in a.pixels().zip(b.pixels()) {
        let ga = luma(pa);
        let gb = luma(pb);
        if ga.abs_diff(gb) > GRAY_DIFF_THRESHOLD as u32 {
            changed += 1;
        }
        total += 1;
    }
    if total == 0 {
        0.0
    } else {
        changed as f64 * 100.0 / total as f64
    }
}

#[inline]
fn luma(p: &Rgb<u8>) -> u32 {
    (p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000
}

/// 這張要不要保留（跟上一張保留的比）。
pub fn should_keep(prev: &RgbImage, cur: &RgbImage, sensitivity_percent: f64) -> bool {
    gray_diff_percent(prev, cur) > sensitivity_percent
}

/// 依 ROI（0.0~1.0 相對座標）裁切，至少 2x2。
pub fn crop_roi(img: &RgbImage, roi: [f64; 4]) -> RgbImage {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return img.clone();
    }
    let [x0, y0, x1, y1] = roi;
    let px0 = ((x0.clamp(0.0, 1.0)) * w as f64).round() as u32;
    let py0 = ((y0.clamp(0.0, 1.0)) * h as f64).round() as u32;
    let mut px1 = ((x1.clamp(0.0, 1.0)) * w as f64).round() as u32;
    let mut py1 = ((y1.clamp(0.0, 1.0)) * h as f64).round() as u32;

    px1 = px1.min(w);
    py1 = py1.min(h);
    if px1 <= px0 + 1 || py1 <= py0 + 1 {
        return img.clone();
    }
    imageops::crop_imm(img, px0, py0, px1 - px0, py1 - py0).to_image()
}

/// 把一頁畫格畫成網格大圖。
///
/// `native` 為 true 時**完全跳過 resize**：單格直接用原圖的 1:1 像素尺寸，
/// Agent 之後裁切或放大都是原生畫質，不會先被縮一次糊掉。
/// 代價是整頁畫布與輸出檔會大非常多（4K × 3 欄 ≈ 11584 寬），由呼叫端決定要不要用。
pub fn compose_page(frames: &[PlacedFrame], cols: u32, rows: u32, native: bool) -> RgbImage {
    let (src_w, src_h) = frames
        .first()
        .map(|f| f.image.dimensions())
        .unwrap_or((1, 1));
    let (cell_w, cell_h) = if native {
        (src_w.max(1), src_h.max(1))
    } else {
        let w = cell_width(cols);
        (w, cell_height(w, src_w, src_h))
    };
    let (pw, ph) = page_size(cols, rows, cell_w, cell_h);

    let mut canvas = RgbImage::from_pixel(pw, ph, BG);

    for (i, frame) in frames.iter().take((cols * rows) as usize).enumerate() {
        let r = (i as u32) / cols;
        let c = (i as u32) % cols;
        let x = GAP + c * (cell_w + GAP);
        let y = GAP + r * (cell_h + LABEL_HEIGHT + GAP);

        // 標題列：整格寬的純黑條，標籤只畫在這裡，縮圖一個像素都不會被壓到
        fill_rect(&mut canvas, x, y, cell_w, LABEL_HEIGHT, TITLE_BG);

        // 尺寸剛好吻合就直接疊上去，不要 clone：原生模式一張 4K 是 23MB，
        // 整頁 20 格每格都 clone 一次會多爆近 500MB（見 HANDOFF 7.5）。
        let ty = (y + LABEL_HEIGHT) as i64;
        if frame.image.width() == cell_w && frame.image.height() == cell_h {
            imageops::overlay(&mut canvas, &frame.image, x as i64, ty);
        } else {
            let scaled = imageops::resize(&frame.image, cell_w, cell_h, RESIZE_FILTER);
            imageops::overlay(&mut canvas, &scaled, x as i64, ty);
        }

        let label = format!("#{} ({:.1}s)", frame.index, frame.time);
        let tag_y = y + (LABEL_HEIGHT - TAG_HEIGHT) / 2;
        draw_tag(&mut canvas, x, tag_y, &label);
    }

    canvas
}

/// 填滿矩形（超出畫布的部分自動裁掉）。
fn fill_rect(canvas: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, color: Rgb<u8>) {
    let (cw, ch) = canvas.dimensions();
    for yy in y..(y + h).min(ch) {
        for xx in x..(x + w).min(cw) {
            canvas.put_pixel(xx, yy, color);
        }
    }
}

/// 紅底白字標籤（高度固定 `TAG_HEIGHT`）。
fn draw_tag(canvas: &mut RgbImage, x: u32, y: u32, text: &str) {
    let scale: u32 = 2;
    let pad_x: u32 = 8;
    let pad_y: u32 = (TAG_HEIGHT - 7 * scale) / 2;
    let tw = text_width(text, scale);
    let th = 7 * scale;

    let w = tw + pad_x * 2;
    let h = th + pad_y * 2;

    let (cw, ch) = canvas.dimensions();
    if x + w > cw || y + h > ch {
        return;
    }

    for yy in y..y + h {
        for xx in x..x + w {
            canvas.put_pixel(xx, yy, LABEL_BG);
        }
    }
    draw_text(canvas, x + pad_x, y + pad_y, text, scale, LABEL_FG);
}

/// 輸出檔名：`{stem}_grid_01.jpg` / `{stem}_grid_01.png`
pub fn page_filename(stem: &str, page: usize, png: bool) -> String {
    if png {
        format!("{stem}_grid_{:02}.png", page)
    } else {
        format!("{stem}_grid_{:02}.jpg", page)
    }
}

/// 單幀原圖檔名（`raw_frames/001.png`）。
///
/// 編號跟圖上的 `#N` 標籤、`PlacedFrame.index` 同一個全域流水號，
/// Agent 看到大圖上的 `#12` 就直接去讀 `012.png`，不用再從大圖裁。
pub fn raw_frame_name(index: usize) -> String {
    format!("{index:03}.png")
}

/// 以 JPEG 品質 92 存檔。
pub fn save_jpeg(img: &RgbImage, path: &std::path::Path) -> anyhow::Result<()> {
    use std::io::BufWriter;
    let file = std::fs::File::create(path)?;
    let mut w = BufWriter::new(file);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut w, JPEG_QUALITY);
    enc.encode_image(img)?;
    Ok(())
}

/// 無損 PNG 存檔（全螢幕密集小字、細微 UI 邊框要保留原樣時用這個）。
pub fn save_png(img: &RgbImage, path: &std::path::Path) -> anyhow::Result<()> {
    use image::ImageEncoder;
    use std::io::BufWriter;
    let file = std::fs::File::create(path)?;
    let mut w = BufWriter::new(file);
    let enc = image::codecs::png::PngEncoder::new(&mut w);
    enc.write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(())
}

/// 依設定挑格式存檔。
pub fn save_page(img: &RgbImage, path: &std::path::Path, png: bool) -> anyhow::Result<()> {
    if png {
        save_png(img, path)
    } else {
        save_jpeg(img, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, c: [u8; 3]) -> RgbImage {
        RgbImage::from_pixel(w, h, Rgb(c))
    }

    #[test]
    fn widths_hit_the_sweet_spot() {
        assert_eq!(cell_width(2), 750);
        assert_eq!(cell_width(3), 500);
        assert_eq!(cell_width(4), 380);
        // 2x3 → 2*750 + 3*16 = 1548（單格大一倍，總寬仍在 1500~1600）
        assert_eq!(page_size(2, 3, 750, 422).0, 1548);
        // 3x3 / 3x4 → 3*500 + 4*16 = 1564
        assert_eq!(page_size(3, 4, 500, 300).0, 1564);
        // 4x4 / 4x5 → 4*380 + 5*16 = 1600
        assert_eq!(page_size(4, 5, 380, 214).0, 1600);
        // 高度要多算每格上方的標題列
        assert_eq!(page_size(3, 4, 500, 300).1, 4 * (300 + LABEL_HEIGHT) + 5 * GAP);
    }

    /// 縮圖一定要用 Lanczos3（改成 Nearest/Triangle 文字會糊掉）。
    #[test]
    fn resize_filter_is_lanczos3() {
        assert!(matches!(RESIZE_FILTER, FilterType::Lanczos3));
    }

    /// 標籤必須待在純黑標題列裡，縮圖的第一個像素不能被壓到。
    #[test]
    fn label_sits_in_black_strip_above_image() {
        let mut img = solid(500, 300, [200, 100, 50]);
        img.put_pixel(0, 0, Rgb([255, 255, 255]));
        let frames = vec![PlacedFrame {
            image: img,
            time: 0.0,
            index: 1,
        }];
        let page = compose_page(&frames, 3, 3, false);
        assert_eq!(page.dimensions().1, 3 * (300 + LABEL_HEIGHT) + 4 * GAP);
        // 標題列是純黑（挑一個不會被紅標籤蓋到的位置）
        assert_eq!(page.get_pixel(GAP + 400, GAP + 5), &TITLE_BG);
        // 縮圖左上角原封不動
        assert_eq!(page.get_pixel(GAP, GAP + LABEL_HEIGHT), &Rgb([255, 255, 255]));
        // 標籤本身是紅底
        assert_eq!(page.get_pixel(GAP + 2, GAP + LABEL_HEIGHT / 2), &LABEL_BG);
    }

    #[test]
    fn identical_frames_are_filtered() {
        let a = solid(64, 64, [10, 10, 10]);
        let b = solid(64, 64, [10, 10, 10]);
        assert_eq!(gray_diff_percent(&a, &b), 0.0);
        assert!(!should_keep(&a, &b, 0.05));
    }

    #[test]
    fn tiny_change_is_kept_at_high_sensitivity() {
        // 64x64 = 4096 px；改 3 px → 0.073% > 0.05% 但 < 0.1%
        let mut b = solid(64, 64, [10, 10, 10]);
        for x in 0..3 {
            b.put_pixel(x, 0, Rgb([255, 255, 255]));
        }
        let a = solid(64, 64, [10, 10, 10]);
        let pct = gray_diff_percent(&a, &b);
        assert!(pct > 0.05 && pct < 0.1, "pct={pct}");
        assert!(should_keep(&a, &b, 0.05));
        assert!(!should_keep(&a, &b, 0.1));
    }

    /// 原生 100% 拼貼：單格必須維持原圖 1:1 像素，不能被縮成 380/500/750px。
    /// 這是整條功能的核心承諾，Agent 之後裁切放大才不會糊。
    #[test]
    fn native_paste_keeps_source_pixel_size() {
        let frames: Vec<PlacedFrame> = (0..2)
            .map(|i| {
                let mut img = solid(320, 180, [30, 40, 50]);
                img.put_pixel(5, 5, Rgb([250, 240, 230]));
                PlacedFrame {
                    image: img,
                    time: i as f64,
                    index: i + 1,
                }
            })
            .collect();

        let page = compose_page(&frames, 3, 4, true);
        // 3 欄、單格 320px 原寬 → 3*320 + 4*16 = 1024
        assert_eq!(page.width(), 3 * 320 + 4 * GAP);
        // 4 列、單格 (180 + 標題列) → 4*(180+24) + 5*16 = 896
        assert_eq!(page.height(), 4 * (180 + LABEL_HEIGHT) + 5 * GAP);

        // 原圖 (5,5) 那個亮點必須原封不動出現在第一格的 (5,5)，證明沒被 resize 過
        assert_eq!(
            page.get_pixel(GAP + 5, GAP + LABEL_HEIGHT + 5),
            &Rgb([250, 240, 230])
        );

        // 沒勾原生時維持老行為：單格 500px、整頁 1564 寬
        let small = compose_page(&frames, 3, 4, false);
        assert_eq!(small.width(), 1564);
    }

    #[test]
    fn crop_roi_uses_relative_coords() {
        let img = solid(200, 100, [1, 2, 3]);
        let out = crop_roi(&img, [0.25, 0.5, 0.75, 1.0]);
        assert_eq!(out.dimensions(), (100, 50));
    }

    #[test]
    fn last_row_stays_dark() {
        let frames: Vec<PlacedFrame> = (0..3)
            .map(|i| PlacedFrame {
                image: solid(100, 50, [200, 200, 200]),
                time: i as f64,
                index: i + 1,
            })
            .collect();
        let page = compose_page(&frames, 3, 3, false);
        // 3x3 只有 3 格，第二排以後應該是 #1C1C1E
        let (w, _h) = page.dimensions();
        let ch = cell_height(cell_width(3), 100, 50);
        let y = GAP + ch + LABEL_HEIGHT + GAP + 5; // 第二排內部（含標題列）
        assert_eq!(page.get_pixel(w / 2, y), &BG);
    }

    #[test]
    fn page_filename_is_padded() {
        assert_eq!(page_filename("螢幕錄影", 1, false), "螢幕錄影_grid_01.jpg");
        assert_eq!(page_filename("a", 12, false), "a_grid_12.jpg");
        assert_eq!(page_filename("螢幕錄影", 1, true), "螢幕錄影_grid_01.png");
        assert_eq!(page_filename("a", 12, true), "a_grid_12.png");
    }

    /// JPEG 品質鎖在 92（文字邊緣不出現壓縮毛邊）。
    #[test]
    fn jpeg_quality_is_92() {
        assert_eq!(JPEG_QUALITY, 92);
    }

    /// 用專案內的截圖當素材，實際產一張 3x4 網格圖，肉眼檢查排版/標籤。
    /// `cargo test --lib render_sample_grid -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn render_sample_grid() {
        let src = image::open("../Screenshot_20261205_162558_378.png")
            .expect("找不到測試素材")
            .to_rgb8();
        let (sw, sh) = (src.width(), src.height());
        // 裁成 16:9
        let crop_h = (sw * 9 / 16).min(sh);
        let base = imageops::crop_imm(&src, 0, 0, sw, crop_h).to_image();

        let frames: Vec<PlacedFrame> = (0..12)
            .map(|i| {
                let mut f = base.clone();
                imageops::brighten(&mut f, i as i32 * 3 - 15);
                PlacedFrame {
                    image: f,
                    time: i as f64 * 0.37,
                    index: i + 1,
                }
            })
            .collect();

        let page = compose_page(&frames, 3, 4, false);
        std::fs::create_dir_all("../artifacts").ok();
        page.save("../artifacts/sample_grid_3x4.jpg").expect("存檔失敗");
        assert_eq!(page.width(), 1564);
    }
}
