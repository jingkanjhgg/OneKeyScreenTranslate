//! One-line retry for outlined captions. A light interior and a dark rim
//! can merge into loops when both differ from the background.
use super::{Area, Frame, Line, Reader};

fn suspect(s: &str) -> bool {
    if s.len() > 128 || s.bytes().filter(u8::is_ascii_alphabetic).count() < 6 {
        return false;
    }
    if !s.bytes().any(|b| b.is_ascii_digit()) {
        return s.contains(['[', ']', '=', '|', '~']) && s.split_whitespace().count() >= 4;
    }
    // Only consider a suffix of repeated, zero-heavy groups. Skip units,
    // monetary values, dates, identifiers and ordinary numbers in dialogue.
    let mut groups = 0;
    let mut digits = 0;
    for word in s
        .trim_end_matches([' ', '.', '!', '?', '。'])
        .split_whitespace()
    {
        if word.len() >= 3 && word.bytes().all(|b| b.is_ascii_digit()) {
            groups += 1;
            digits += word.len();
        } else if groups != 0 || !word.bytes().all(|b| b.is_ascii_alphabetic() || b == b'\'') {
            return false;
        }
    }
    groups >= 2 && digits >= 8 && s.matches('0').count() * 2 >= digits
}

fn cues(s: &str, limit: usize) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_ascii_alphabetic() && c != '\'')
        .map(|w| w.trim_matches('\''))
        .filter(|w| !w.is_empty())
        .take(limit)
        .filter(|w| {
            matches!(
                *w,
                "no" | "not"
                    | "never"
                    | "none"
                    | "cannot"
                    | "without"
                    | "unless"
                    | "except"
                    | "only"
                    | "before"
                    | "after"
                    | "until"
            ) || w.ends_with("n't")
        })
}

fn agrees(old: &str, new: &str) -> bool {
    let digits = old.bytes().filter(u8::is_ascii_digit).count();
    let letters = |s: &str| s.bytes().filter(u8::is_ascii_alphabetic).count();
    if !new.ends_with(['.', '!', '?'])
        || !new
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || b" '-.,?!".contains(&b))
        || new.split_whitespace().count() < 4
        || old.len().abs_diff(new.len()) > old.len() / 3
        // Never accept a retry which just drops the numeric suffix.
        || (digits != 0 && letters(new) < letters(old) + digits.div_ceil(2))
    {
        return false;
    }
    // Compare negation and conditions up to the unreadable numeric suffix.
    // A retry may legitimately recover new words there, e.g. "until dawn".
    let limit = if digits == 0 {
        usize::MAX
    } else {
        old.split_whitespace()
            .take_while(|w| !w.as_bytes()[0].is_ascii_digit())
            .count()
    };
    if !cues(&old.to_ascii_lowercase().replace('’', "'"), limit)
        .eq(cues(&new.to_ascii_lowercase(), limit))
    {
        return false;
    }
    // Require one intact word or two surviving word starts.
    let mut starts = 0;
    for word in old
        .split_whitespace()
        .filter(|w| w.len() >= 4 && w.is_ascii())
    {
        if new.split_whitespace().any(|w| w.eq_ignore_ascii_case(word)) {
            return true;
        }
        if new.split_whitespace().any(|w| w.starts_with(&word[..3])) {
            starts += 1;
        }
    }
    starts >= 2
}

fn caption_area(f: &Frame, (x, y, w, h): Area) -> bool {
    let (_, _, fw, fh) = f.area;
    (16..=72).contains(&h)
        && (5 * h..=1800).contains(&w)
        && x >= 0
        && y >= fh / 2
        && x + w <= fw
        && y + h <= fh
        && (2 * x + w - fw).abs() <= fw / 3
}

fn mask(f: &Frame, (x, y, w, h): Area) -> Option<(Vec<u8>, Area)> {
    if !caption_area(f, (x, y, w, h)) {
        return None;
    }
    let fw = f.area.2;
    let pad = (h / 10).clamp(2, 5);
    let mut pixels = vec![255; ((w + 32) * (h + 32)) as usize];
    let mut white = 0;
    let mut shadow = 0;
    let mut outlined = 0;
    let (mut left, mut right) = (w, 0);
    let dark = |i: i32| f.data[i as usize..][..3].iter().all(|&c| c <= 96);
    for row in 0..h {
        for col in 0..w {
            let i = 4 * ((y + row) * fw + x + col);
            if dark(i) {
                shadow += 1;
            } else if f.data[i as usize..][..3].iter().all(|&c| c >= 200) {
                pixels[((row + 16) * (w + 32) + col + 16) as usize] = 0;
                white += 1;
                left = left.min(col);
                right = right.max(col + 1);
                if col >= pad && dark(i - 4 * pad)
                    || col + pad < w && dark(i + 4 * pad)
                    || row >= pad && dark(i - 4 * fw * pad)
                    || row + pad < h && dark(i + 4 * fw * pad)
                {
                    outlined += 1;
                }
            }
        }
    }
    let area = w * h;
    if white * 20 < area
        || white * 3 > area
        || shadow * 2 >= area
        || outlined * 4 < white * 3
        || (right - left) * 3 < 2 * w
    {
        return None;
    }
    // Keep the cover inside the original box. Drop stray scenery at either end.
    let a = (left - pad - 1).max(0);
    let b = (right + pad + 1).min(w);
    Some((pixels, (x + a, y, b - a, h)))
}

pub(super) fn repair(reader: &mut Reader, f: &Frame, lines: &mut Vec<Line>) {
    if reader.language() > 1 {
        return;
    }
    repair_with(f, lines, |pixels, w, h| {
        reader.read_row_buffer(pixels, w, h, 90)
    });
}

fn repair_with(
    f: &Frame,
    lines: &mut [Line],
    mut read: impl FnMut(&[u8], i32, i32) -> Option<String>,
) {
    // Bound pixel scans separately. Only outlined rows spend an OCR attempt.
    for (line, (pixels, rect)) in lines
        .iter_mut()
        .filter(|l| caption_area(f, l.rect) && suspect(&l.text))
        .take(4)
        .filter_map(|line| mask(f, line.rect).map(|m| (line, m)))
        .take(2)
    {
        let (_, _, w, h) = line.rect;
        if let Some(new) = read(&pixels, w + 32, h + 32).filter(|s| agrees(&line.text, s)) {
            line.text = new;
            line.rect = rect;
            line.color = f.color(rect);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_only_damaged_captions_with_matching_words() {
        let old = "They waited 60080 0900";
        assert!(suspect(old));
        assert!(agrees(old, "They waited for us."));
        assert!(!agrees(old, "The shop opens soon."));
        assert!(!agrees(old, "They waited 20 days."));
        assert!(!agrees(
            "Call the main office 6000 0000",
            "Call the main office."
        ));
        assert!(suspect("We watched] the storm."));
        assert!(!suspect("They waited for us."));
        assert!(!suspect("Meet at 10:30 tomorrow."));
        assert!(!suspect("Pressure reached 10000 0000 Pa."));
    }

    fn outlined_frame() -> Frame {
        let mut frame = Frame {
            area: (0, 0, 320, 180),
            data: vec![145; 320 * 180 * 4],
        };
        for x in (80..240).step_by(9) {
            for y in 125..137 {
                let i = (y * 320 + x) * 4;
                frame.data[i - 8..i + 16].fill(32);
                frame.data[i..i + 8].fill(255);
            }
        }
        frame
    }

    #[test]
    fn require_a_separate_rim_and_trim_stray_background() {
        let mut frame = outlined_frame();
        let bounds = (60, 120, 200, 22);
        let (pixels, rect) = mask(&frame, bounds).unwrap();
        assert_eq!(rect, (77, 120, 161, 22));
        assert_eq!(pixels.iter().filter(|&&p| p == 0).count(), 18 * 12 * 2);
        frame
            .data
            .iter_mut()
            .filter(|v| **v == 145)
            .for_each(|v| *v = 32);
        assert!(mask(&frame, bounds).is_none());
    }

    fn row(y: i32, text: &str) -> Line {
        Line {
            rect: (60, y, 200, 22),
            height: 22,
            color: 0,
            text: text.to_owned(),
            translated: String::new(),
            cell: None,
        }
    }

    #[test]
    fn outlined_retry_preserves_negation_and_conditions() {
        let f = outlined_frame();
        for (old, new) in [
            (
                "We should not leave] the room.",
                "We should leave the room.",
            ),
            ("They can't go] back home.", "They can go back home."),
            (
                "We should] leave the room.",
                "We should not leave the room.",
            ),
            ("We must leave] before dawn.", "We must leave after dawn."),
            ("Only open] the back door.", "Open the back door."),
            ("They never go 60080 0900", "They go across the lake."),
        ] {
            let mut lines = [row(120, old)];
            let original = lines.clone();
            let mut called = false;
            repair_with(&f, &mut lines, |_, _, _| {
                called = true;
                Some(new.into())
            });
            assert!(called, "{old}");
            assert_eq!(lines, original, "{old} -> {new}");
        }
        assert!(agrees(
            "We should NOT] leave the room.",
            "We should not leave the room."
        ));
        assert!(agrees(
            "They can’t go] back home.",
            "They can't go back home."
        ));
        assert!(agrees("They waited 60080 0900", "They waited until dawn."));
    }

    #[test]
    fn prompts_and_plain_rows_leave_retries_for_captions() {
        let f = outlined_frame();
        let prompt = "Press [Enter] to continue";
        assert!(suspect(prompt));
        let mut lines = vec![
            row(10, prompt),
            row(40, prompt),
            row(90, prompt),
            row(100, prompt),
            row(120, "They waited 60080 0900"),
        ];
        let original = lines.clone();
        let mut calls = 0;
        repair_with(&f, &mut lines, |_, w, h| {
            calls += 1;
            assert_eq!((w, h), (232, 54));
            Some("They waited for us.".into())
        });
        assert_eq!(calls, 1);
        assert_eq!(lines[..4], original[..4]);
        assert_eq!(lines[4].text, "They waited for us.");
        assert_eq!(lines[4].rect, (77, 120, 161, 22));
    }

    #[test]
    fn rejected_reads_count_towards_the_limit_and_scans_are_bounded() {
        let f = outlined_frame();
        let caption = row(120, "Call the main office 6000 0000");
        let mut lines = vec![caption.clone(); 3];
        let mut calls = 0;
        repair_with(&f, &mut lines, |_, _, _| {
            calls += 1;
            Some("Call the main office.".into())
        });
        assert_eq!(calls, 2);
        assert_eq!(lines, vec![caption.clone(); 3]);
        let mut lines = vec![row(90, "Press [Enter] to continue"); 4];
        lines.push(caption);
        repair_with(&f, &mut lines, |_, _, _| panic!("scan limit exceeded"));
    }
}
