//! Optional CPU-only PP-OCRv5 recognizer. Tesseract still locates line boxes.
//! No downloads or network access. A missing runtime leaves primary OCR unchanged.
use crate::vision::{Area, Frame};
use ort::{session::Session, value::Tensor};
use std::path::Path;
pub struct Paddle {
    net: Session,
    abc: Vec<char>,
}
impl Paddle {
    pub fn open(dir: &Path) -> Option<Self> {
        let lib = dir.join("onnxruntime.dll");
        let model = dir.join("inference.onnx");
        let mut abc: Vec<char> = std::fs::read_to_string(dir.join("alphabet.txt"))
            .ok()?
            .trim_end_matches(['\r', '\n'])
            .chars()
            .collect();
        if !lib.is_file() || !model.is_file() || abc.len() != 436 {
            return None;
        }
        abc.push(' ');
        std::panic::catch_unwind(|| {
            ort::init_from(lib.to_string_lossy())
                .with_name("screen-reader")
                .with_telemetry(false)
                .commit()
                .ok()?;
            let net = Session::builder()
                .ok()?
                .with_intra_threads(2)
                .ok()?
                .with_inter_threads(1)
                .ok()?
                .commit_from_file(&model)
                .ok()?;
            Some(Self { net, abc })
        })
        .ok()
        .flatten()
    }
    pub fn recognize(&mut self, f: &Frame, r: Area) -> Option<(String, f32)> {
        let (x, y, w, h) = r;
        let (_, _, fw, fh) = f.area;
        if w < 8 || h < 6 || x < 0 || y < 0 || x + w > fw || y + h > fh || w > h * 44 {
            return None;
        }
        let pad = 2.max(h / 6);
        let ax = (x - pad).max(0);
        let ay = (y - pad).max(0);
        let width = (x + w + pad).min(fw) - ax;
        let height = (y + h + pad).min(fh) - ay;
        let real = (width * 48 / height).clamp(16, 1536) as usize;
        let stride = real.max(320).next_multiple_of(8);
        let mut pixels = vec![0.0f32; 3 * stride * 48];
        for row in 0..48 {
            let dy = ((row as f32 + 0.5) * height as f32 / 48. - 0.5).max(0.);
            let a = (dy as i32 + ay) * fw;
            let b = if dy as i32 + 1 < height { a + fw } else { a };
            let v = dy.fract();
            for col in 0..real {
                let dx = ((col as f32 + 0.5) * width as f32 / real as f32 - 0.5).max(0.);
                let l = dx as i32 + ax;
                let q = (l + 1).min(ax + width - 1);
                let u = dx.fract();
                for c in 0..3 {
                    let val = |pos: i32| f.data[pos as usize * 4 + c] as f32;
                    let interp = |y| val(y + l) * (1. - u) + val(y + q) * u;
                    pixels[(48 * c + row) * stride + col] =
                        (interp(a) * (1. - v) + interp(b) * v) / 127.5 - 1.;
                }
            }
        }
        let input =
            Tensor::from_array(([1usize, 3, 48, stride], pixels.into_boxed_slice())).ok()?;
        let outputs = self.net.run(ort::inputs![input]).ok()?;
        let (shape, values) = outputs[0].try_extract_tensor::<f32>().ok()?;
        if shape.len() != 3 || shape[2] as usize != self.abc.len() + 1 {
            return None;
        }
        decode(values, &self.abc)
    }
}
fn decode(scores: &[f32], abc: &[char]) -> Option<(String, f32)> {
    let mut s = String::new();
    let mut prev = 0;
    let mut count = 0;
    let mut sum = 0.;
    for row in scores.chunks_exact(abc.len() + 1) {
        let (index, score) = row.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
        if index != 0 && index != prev {
            s.push(abc[index - 1]);
            count += 1;
            sum += score
        }
        prev = index;
    }
    (count > 0).then(|| (s.trim().to_owned(), sum / count as f32))
}
pub fn improvement(old: &str, new: &str, score: f32, confidence: f32) -> bool {
    if score < 0.93
        || !score.is_finite()
        || new.trim().len() < 2
        || new.chars().any(char::is_control)
    {
        return false;
    }
    let nums = |s: &str| {
        s.chars()
            .filter(|c| c.is_ascii_digit() || "$€¥%".contains(*c))
            .collect::<String>()
    };
    if nums(old) != nums(new) {
        return false;
    }
    let norm = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphabetic)
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let a = norm(old);
    let b = norm(new);
    if a == b || b.len() < 3 || a.len().abs_diff(b.len()) > 3 {
        return false;
    }
    let common = a
        .as_bytes()
        .windows(2)
        .filter(|pair| b.as_bytes().windows(2).any(|x| &x == pair))
        .count();
    confidence < 85. && common * 2 >= a.len().saturating_sub(1) && !crate::translate::verbatim(new)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicates_need_blank() {
        let scores = [0., 1., 0., 1., 1., 0., 0., 1.];
        assert_eq!(decode(&scores, &['a']).unwrap().0, "aa");
    }
    #[test]
    fn rejects_change_in_price() {
        assert!(!improvement("Save $20", "Save $29", 0.99, 23.))
    }
}
