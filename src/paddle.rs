//! Optional CPU-only PP-OCRv5 recognizer. Tesseract still locates line boxes.
//! No downloads or network access. A missing runtime leaves primary OCR unchanged.
use crate::{
    config::Config,
    translate,
    vision::{Area, Frame},
};
use ort::{session::Session, value::Tensor};
use regex::Regex;
use std::{path::Path, sync::LazyLock};

pub(crate) fn eligible(f: &Frame, (x, y, w, h): Area) -> bool {
    let (_, _, fw, fh) = f.area;
    w >= 8
        && h >= 6
        && x >= 0
        && y >= 0
        && x.checked_add(w).is_some_and(|right| right <= fw)
        && y.checked_add(h).is_some_and(|bottom| bottom <= fh)
        && w <= h.saturating_mul(44)
}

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
        if !eligible(f, r) {
            return None;
        }
        let (x, y, w, h) = r;
        let (_, _, fw, fh) = f.area;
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
// Keep values in reading order and compare the original spelling, including units.
fn values(s: &str) -> impl Iterator<Item = &str> {
    translate::VALUES.find_iter(s).map(|m| m.as_str())
}
// A broken extension can prevent the first pass from recognizing a filename.
// Allow a single stray glyph in that extension to become a letter, with
// every other character (including digits and separators) unchanged.
pub(crate) fn repaired_extension(old: &str, new: &str) -> bool {
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    let a = compact(old);
    let b = compact(new);
    let Some((base, ext)) = b.rsplit_once('.') else {
        return false;
    };
    let Some((prefix, prior)) = a.rsplit_once('.') else {
        return false;
    };
    if base != prefix
        || !(2..=6).contains(&ext.len())
        || !ext.bytes().all(|c| c.is_ascii_alphabetic())
        || ext.len() != prior.len()
    {
        return false;
    }
    let mut changes = prior.bytes().zip(ext.bytes()).filter(|(a, b)| a != b);
    changes
        .next()
        .is_some_and(|(c, _)| matches!(c, b'|' | b'[' | b']'))
        && changes.next().is_none()
}

fn protected(s: &str) -> impl Iterator<Item = &str> {
    static TERMS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)
            [0-9$€£¥%<>≤≥≠=+−±-] | n['’]t\b |
            \b(?:no|not|never|none|cannot|without|unless|except|only|
                 yes|on|off|in|out|up|down|enabled?|disabled?|allow|deny|start|stop|open|close|
                 before|after|above|below|minimum|maximum|left|right|reset|delete|keep|remove|discard)\b",
        )
        .unwrap()
    });
    TERMS.find_iter(s).map(|m| m.as_str())
}

static DEFAULT: LazyLock<Config> = LazyLock::new(Config::default);
pub(crate) fn candidate(text: &str) -> bool {
    text.is_ascii() && translate::known(text, &DEFAULT).is_none()
}
pub fn improvement(old: &str, new: &str, score: f32, confidence: f32) -> bool {
    if !(0.93..=1.).contains(&score)
        || !(0.0..85.).contains(&confidence)
        || new.trim().len() < 2
        || new.chars().any(char::is_control)
        || old == new
        || translate::verbatim(new)
        || !candidate(old)
        || (!values(old).eq(values(new)) && !(score >= 0.98 && repaired_extension(old, new)))
    {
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
    if a == b {
        // Only a recognized label can justify changing word boundaries alone.
        let compact = |s: &str| s.split_whitespace().collect::<String>();
        return translate::known(new, &DEFAULT).is_some()
            && compact(old).eq_ignore_ascii_case(&compact(new));
    }
    if b.len() < 3
        || a.len().abs_diff(b.len()) > 3
        || !protected(&old.to_ascii_lowercase()).eq(protected(&new.to_ascii_lowercase()))
    {
        return false;
    }
    let common = a
        .as_bytes()
        .windows(2)
        .filter(|pair| b.as_bytes().windows(2).any(|x| &x == pair))
        .count();
    common * 2 >= a.len().saturating_sub(1)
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
    #[test]
    fn rejects_changed_values_and_opposite_instructions() {
        for (old, new) in [
            ("Savc $12.50", "Save $1250"),
            ("Savc .99", "Save 0.99"),
            ("Savc 1,250", "Save 1250"),
            ("Savc 30%", "Save 30"),
            ("export FILE=./a.json", "export FILE=./b.json"),
            ("export FILE=./ab.j5on", "export FILE=./ab.json"),
            ("Limit 5 V", "Limit 5 A"),
            ("Set output >= 5 V", "Set outputs <= 5 V"),
            ("Set output -5 V", "Set outputs 5 V"),
            ("Do not restart", "Do restart"),
            ("Move cursor left", "Move cursor right"),
            ("Reset account", "Delete account"),
            ("Press F5 to refresh", "Press H5 to refresh"),
            ("Rate 10 MB/s", "Rates 10 MB"),
            ("Can't restart", "Can restart"),
            ("Sign in", "Sign out"),
            ("Please sign in", "Please sign out"),
            ("No", "Now"),
            (
                "Please enable notifications",
                "Please disable notifications",
            ),
        ] {
            assert!(!improvement(old, new, 0.99, 40.), "{old} -> {new}");
        }
    }
    #[test]
    fn accepts_typo_and_known_spacing_repairs_only_with_good_evidence() {
        for (old, new) in [
            ("Savc $12.50", "Save $12.50"),
            ("Conncction failed", "Connection failed"),
            ("Do not restort", "Do not restart"),
            ("D own load", "Download"),
            ("S ignin", "Sign in"),
            (
                "export STORE_PATH=. /data/settings .]son",
                "export STORE_PATH=./data/settings.json",
            ),
        ] {
            assert!(improvement(old, new, 0.99, 40.), "{old} -> {new}");
            assert!(!improvement(old, new, 0.92, 40.));
            assert!(!improvement(old, new, 0.99, 85.));
        }
        assert!(!improvement("A part", "Apart", 0.99, 40.));
        assert!(!improvement("Sign-in", "Sign in", 0.99, 40.));
        assert!(!improvement("Savc", "Save", f32::NAN, 40.));
        assert!(!improvement("Savc", "Save", 1.02, 40.));
    }
    #[test]
    fn retry_boxes_are_relative_to_the_captured_frame() {
        let f = Frame {
            area: (-640, 50, 400, 24),
            data: vec![0; 400 * 24 * 4],
        };
        assert!(eligible(&f, (392, 18, 8, 6)));
        assert!(eligible(&f, (0, 0, 264, 6)));
        for r in [
            (0, 0, 265, 6),
            (0, 0, 8, 5),
            (0, 0, 7, 6),
            (-1, 0, 8, 6),
            (393, 18, 8, 6),
            (0, 19, 8, 6),
            (i32::MAX, 0, 8, 6),
        ] {
            assert!(!eligible(&f, r), "{r:?}");
        }
    }
}
