//! Recognize plain columns without resampling a desktop full of blank
//! pixels. Everything outside the selected area must be *exactly* flat.
//! This is applied to the same grayscale input the OCR engine receives.
use super::Area;

pub(super) struct View {
    pub area: Area,
    pub native: bool,
    pub block: bool,
}

pub(super) fn plain(gray: &[u8], w: i32, h: i32, align: i32) -> Option<View> {
    if w < 960 || h < 32 || gray.len() != w as usize * h as usize {
        return None;
    }
    let bg = gray[0];
    let mut rows: Vec<Area> = Vec::new();
    let mut left = w;
    let mut right = 0;
    for (y, row) in gray.chunks_exact(w as usize).enumerate() {
        // Most panels containing borders, photos or gradients fail early.
        if row[0] != bg || row[row.len() - 1] != bg {
            return None;
        }
        if row[1..] == row[..row.len() - 1] {
            continue;
        }
        let a = row.iter().position(|&p| p != bg)? as i32;
        let b = w - row.iter().rev().position(|&p| p != bg)? as i32;
        let y = y as i32;
        left = left.min(a);
        right = right.max(b);
        if let Some(r) = rows.last_mut().filter(|r| y - r.1 - r.3 <= 3) {
            let end = (r.0 + r.2).max(b);
            r.0 = r.0.min(a);
            r.2 = end - r.0;
            r.3 = y + 1 - r.1;
            if r.3 > 72 {
                return None;
            }
        } else {
            if rows.len() >= 64 {
                return None;
            }
            rows.push((a, y, b - a, 1));
        }
    }
    let first = rows.first()?;
    let last = rows.last()?;
    let min_h = rows.iter().map(|r| r.3).min()?;
    if min_h < 10
        || rows
            .iter()
            .any(|r| r.3 * 3 > min_h * 4 || (r.0 - first.0).abs() > min_h / 2 || r.2 < 5 * r.3)
    {
        return None;
    }
    // Look for repeated runs as wide as a full glyph. Spacing alone
    // confuses the internal gaps of Japanese glyphs with word breaks.
    // Avoid crossing a gutter. A block of mixed scripts also needs a
    // consistent baseline pitch to keep distinct controls separated.
    let tallest = rows.iter().map(|r| r.3).max()?;
    let mut wide_rows = 0;
    for &(x, y, width, height) in &rows {
        let (mut gap, mut ink, mut runs, mut wide) = (0, 0, 0, 0);
        for col in x..=x + width {
            let visible = col < x + width
                && (y..y + height).any(|r| gray[(r * w + col) as usize].abs_diff(bg) > 38);
            if visible {
                if gap >= height {
                    return None;
                }
                gap = 0;
                ink += 1;
            } else {
                if ink > 0 {
                    wide += usize::from(ink * 3 >= tallest * 2 && ink * 10 <= tallest * 11);
                    runs += 1;
                    ink = 0;
                }
                gap += 1;
            }
        }
        if runs < 6 {
            return None;
        }
        wide_rows += usize::from(wide * 3 > runs);
    }
    let block = wide_rows > 0;
    if block {
        if rows.len() < 3 || (rows.len() < 4 && (wide_rows != rows.len() || min_h < 24)) {
            return None;
        }
        // Latin and kana ascenders can alternate even on a regular grid.
        // Estimate the pitch over the entire column, not just its first pair.
        let steps = (rows.len() - 1) as i32;
        let pitch = (last.1 - first.1 + steps / 2) / steps;
        if pitch > 4 * tallest
            || rows
                .windows(2)
                .any(|p| (p[1].1 - p[0].1 - pitch).abs() > min_h / 4)
        {
            return None;
        }
    }
    let start = |v: i32| (v - 18).max(0) / align * align;
    let end = |v: i32, n: i32| ((v + 18 + align - 1) / align * align).min(n);
    let x = start(left);
    let y = start(first.1);
    let width = end(right, w) - x;
    let height = end(last.1 + last.3, h) - y;
    if i64::from(width) * i64::from(height) * 5 > i64::from(w) * i64::from(h) * 4 {
        return None;
    }
    Some(View {
        area: (x, y, width, height),
        native: min_h >= 24,
        block,
    })
}

// The destination of each row ends no later than its source, even with
// top/side margins of zero. Leave the original BGRA frame untouched for
// box colors, verification, overlay positioning and subsequent comparisons.
pub(super) fn compact(gray: &mut Vec<u8>, stride: i32, (x, y, w, h): Area) {
    for row in 0..h {
        let src = (stride * (y + row) + x) as usize;
        gray.copy_within(src..src + w as usize, (row * w) as usize);
    }
    gray.truncate((w * h) as usize);
}

#[cfg(test)]
mod tests {
    use super::*;
    const W: i32 = 1024;
    const H: i32 = 240;

    fn stamp(gray: &mut [u8], x: i32, y: i32, width: i32, height: i32) {
        for i in 0..18 {
            for row in y..y + height {
                let a = (row * W + x + i * (width + 4)) as usize;
                gray[a..a + width as usize].fill(41);
            }
        }
    }

    #[test]
    fn trimmed_raster_preserves_every_non_background_sample_and_scale_phase() {
        for (x, y) in [(1, 0), (62, 91), (806, H - 16)] {
            let mut pixels = vec![251; (W * H) as usize];
            stamp(&mut pixels, x, y, 8, 16);
            for d in [2, 3] {
                let view = plain(&pixels, W, H, d).unwrap();
                assert!(!view.native && !view.block);
                let (a, b, w, h) = view.area;
                assert_eq!((a % d, b % d), (0, 0));
                let mut small = pixels.clone();
                compact(&mut small, W, view.area);
                assert_eq!(small.len(), (w * h) as usize);
                let mut restored = vec![251; pixels.len()];
                for (row, line) in small.chunks_exact(w as usize).enumerate() {
                    let i = ((b + row as i32) * W + a) as usize;
                    restored[i..i + line.len()].copy_from_slice(line);
                }
                assert_eq!(pixels, restored);
            }
        }
    }

    #[test]
    fn larger_rows_and_wide_glyphs_need_consistent_spacing() {
        for width in [13, 26] {
            let mut g = vec![254; (W * H) as usize];
            for y in [18, 88, 158] {
                stamp(&mut g, 33, y, width, 30);
            }
            let view = plain(&g, W, H, 2).unwrap();
            assert!(view.native);
            assert_eq!(view.block, width == 26);
            g[0] = 0;
            assert!(plain(&g, W, H, 2).is_none());
        }
        let mut g = vec![252; (W * H) as usize];
        stamp(&mut g, 40, 10, 12, 30);
        stamp(&mut g, 40, 70, 26, 30);
        stamp(&mut g, 40, 130, 12, 30);
        assert!(plain(&g, W, H, 2).is_none());
        let mut irregular = g.clone();
        stamp(&mut irregular, 40, 207, 26, 30);
        assert!(plain(&irregular, W, H, 2).is_none());
        stamp(&mut g, 40, 190, 26, 30);
        assert!(plain(&g, W, H, 2).unwrap().block);

        let mut bilingual = vec![252; (W * H) as usize];
        for (j, y) in [10, 56, 110, 156, 210].iter().enumerate() {
            stamp(&mut bilingual, 40, *y, if j % 2 == 0 { 9 } else { 20 }, 23);
        }
        let view = plain(&bilingual, W, H, 2).unwrap();
        assert!(view.block && !view.native);
    }

    #[test]
    fn do_not_discard_faint_marks_gutters_or_new_edge_content() {
        let mut g = vec![254; (W * H) as usize];
        assert!(plain(&g, W, H, 2).is_none());
        stamp(&mut g, 120, 90, 9, 20);
        assert!(plain(&g, W, H, 2).is_some());
        for index in [70, W - 1, W * H - 1, 90 * W + W - 1, 221 * W + 456] {
            g[index as usize] = 253;
            assert!(plain(&g, W, H, 2).is_none());
            g[index as usize] = 254;
        }
        stamp(&mut g, 620, 90, 9, 20);
        assert!(plain(&g, W, H, 2).is_none());
    }
}
