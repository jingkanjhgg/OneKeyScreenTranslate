//! Verify clocks clipped by sparse OCR. Time values come only from the
//! current row, and the entire message must match the first reading.
use super::{overlap, Area, Focus, Frame, Line, Reader};
use crate::terminal::{clock_prefix, clock_rows};

pub(super) fn repair(reader: &mut Reader, f: &Frame, lines: &mut [Line]) {
    repair_with(f, lines, |rect, mode| reader.focus_text(f, rect, mode));
}

// Sparse OCR can skip a whole numeric column. Require the two separated
// dots in both colon cells of a fixed-pitch eight-character clock.
fn clock_ink(f: &Frame, line: &Line) -> Option<Area> {
    let (x, y, w, h) = line.rect;
    let n = line.text.len() as i32;
    if !(9..=36).contains(&h)
        || !(8..=160).contains(&n)
        || !line.text.is_ascii()
        || !line.text.as_bytes()[0].is_ascii_alphabetic()
        || !line.text.contains(' ')
    {
        return None;
    }
    let pitch = (w + n / 2) / n;
    if !(6..=24).contains(&pitch) || !(pitch..=3 * pitch).contains(&h) || x < 9 * pitch {
        return None;
    }
    let left = (x - 11 * pitch).max(0);
    let ink @ (a, _, c, d) = f.ink_bounds((left, y, x - left - 1, h))?;
    if (c - 8 * pitch).abs() > pitch
        || d < h / 2
        || !(pitch * 2 / 3..=pitch * 3).contains(&(x - a - c))
    {
        return None;
    }
    crate::terminal::clock_dots(f, ink, pitch, line.color).then_some(ink)
}

fn recover_column(
    f: &Frame,
    lines: &mut [Line],
    mut read: impl FnMut(Area, Focus) -> Option<String>,
) {
    let mut rows: Vec<_> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let ink = clock_ink(f, line)?;
            if lines.iter().any(|other| overlap(ink, other.rect) != 0)
                || crate::translate::verbatim(&line.text)
            {
                return None;
            }
            Some((i, ink))
        })
        .collect();
    rows.sort_by_key(|(_, r)| r.1);
    let mut start = 0;
    let mut group = &rows[..0];
    for i in 1..rows.len() {
        let (j, r) = rows[i];
        let (k, first) = rows[start];
        let h = lines[k].rect.3;
        let step = rows[start + 1].1 .1 - first.1;
        if (r.0 - first.0).abs() > 3
            || (r.2 - first.2).abs() > 3
            || (lines[j].rect.0 - lines[k].rect.0).abs() > h / 3
            || lines[j].color != lines[k].color
            || !(h..=3 * h).contains(&step)
            || (r.1 - rows[i - 1].1 .1 - step).abs() > 3
        {
            start = i;
        } else if i + 1 - start > group.len() {
            group = &rows[start..=i];
        }
    }
    if group.len() < 4 {
        return;
    }
    let mut verified = vec![];
    for &(i, ink) in group.iter().take(6) {
        let line = &lines[i];
        let (x, y, w, h) = line.rect;
        let rect = (ink.0, y, x + w - ink.0, h);
        let Some(stamp) = read(ink, Focus::Native) else {
            continue;
        };
        let full = format!("{stamp} {}", line.text);
        if stamp.len() != 8 || clock_prefix(&full) != 9 {
            continue;
        }
        let Some(check) = read(rect, Focus::Row) else {
            continue;
        };
        let Some((clock, body)) = check.split_once(' ') else {
            continue;
        };
        if body.trim_start() != line.text
            || (clock != stamp && read(ink, Focus::Row).as_ref() != Some(&stamp))
        {
            continue;
        }
        verified.push((i, rect, full));
    }
    if verified.len() >= 4 {
        for (i, rect, full) in verified {
            lines[i].rect = rect;
            lines[i].text = full;
        }
    }
}

fn repair_with(f: &Frame, lines: &mut [Line], mut read: impl FnMut(Area, Focus) -> Option<String>) {
    if lines.len() < 4 {
        return;
    }
    let mut budget = 12usize;
    let mut retry = |rect, mode| {
        budget = budget.checked_sub(1)?;
        read(rect, mode)
    };
    let rows = clock_rows(f, lines);
    if rows.is_empty() && lines.iter().all(|l| clock_prefix(&l.text) == 0) {
        return recover_column(f, lines, retry);
    }
    let known = rows.iter().filter(|r| r.prefix == 9).count();
    let mut verified = vec![];
    for row in rows.into_iter().filter(|r| r.prefix != 9) {
        let line = &lines[row.index];
        let (x, y, w, h) = line.rect;
        let rect = (row.stamp.0, y, x + w - row.stamp.0, h);
        let Some(full) = [Focus::Row, Focus::Native]
            .into_iter()
            .filter_map(|mode| retry(rect, mode))
            .find(|s| clock_prefix(s) == 9 && s[9..] == line.text[row.prefix..])
        else {
            continue;
        };
        // A conflicting digit needs independent evidence from the clock alone.
        if !full[..9].ends_with(&line.text[..row.prefix])
            && retry(row.stamp, Focus::Row).as_deref() != Some(&full[..8])
        {
            continue;
        }
        verified.push((row.index, rect, full));
    }
    if known + verified.len() >= 3 {
        for (index, rect, full) in verified {
            lines[index].text = full;
            lines[index].rect = rect;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(count: i32) -> (Frame, Vec<Line>) {
        let mut frame = Frame {
            area: (0, 0, 320, 32 * count + 16),
            data: vec![0; 320 * (32 * count + 16) as usize * 4],
        };
        let mut lines = vec![];
        for i in 0..count {
            let y = 16 + 32 * i;
            let prefix = match i {
                1 => ":07 ",
                2 => ":45:19 ",
                _ => "",
            };
            for (j, c) in "09:45:10 Found 12 items".chars().enumerate() {
                if c != ' ' {
                    for b in y..y + 14 {
                        let k = (b * 320 + 20 + 10 * j as i32) as usize * 4;
                        frame.data[k..k + 9 * 4].fill(220);
                    }
                }
            }
            let x = 110 - prefix.len() as i32 * 10;
            lines.push(Line {
                rect: (x, y, 250 - x, 14),
                height: 14,
                color: 0,
                cell: None,
                text: format!("{prefix}Found 12 items"),
                translated: String::new(),
            });
        }
        (frame, lines)
    }
    // Only the message survived the first pass. The left strip still has
    // eight monospaced glyphs with two colons, followed by two blank cells.
    fn unseeded() -> (Frame, Vec<Line>) {
        let (mut f, mut lines) = sample(4);
        for line in &mut lines {
            let y = line.rect.1;
            line.text = "Found 12 items".into();
            line.rect = (120, y, 140, 14);
            for row in 0..14 {
                let start = ((y + row) * 320) as usize * 4;
                let pixels = &mut f.data[start..start + 320 * 4];
                pixels.copy_within(110 * 4..250 * 4, 120 * 4);
                pixels[110 * 4..120 * 4].fill(0);
                for x in [40, 70] {
                    pixels[x * 4..(x + 10) * 4].fill(0);
                    if matches!(row, 3 | 4 | 9 | 10) {
                        pixels[(x + 3) * 4..(x + 6) * 4].fill(220);
                    }
                }
            }
        }
        (f, lines)
    }
    #[test]
    fn verifies_each_clock_even_when_the_whole_column_is_missing() {
        let (f, mut lines) = unseeded();
        let times = ["23:59:56", "00:00:02", "00:01:41", "00:01:41"];
        let mut calls = 0;
        repair_with(&f, &mut lines, |r, _| {
            calls += 1;
            let time = times[((r.1 - 16) / 32) as usize];
            if r.2 < 90 {
                Some(time.into())
            } else {
                Some("@0:01:47 Found 12 items".into())
            }
        });
        assert_eq!(calls, 12);
        for (line, time) in lines.iter().zip(times) {
            assert_eq!(line.text, format!("{time} Found 12 items"));
            assert_eq!(line.rect.0, 20);
        }
        let out = crate::terminal::extract(&f, &mut lines, |_| None);
        assert!(lines.is_empty());
        assert_eq!(out.len(), 4);
        assert!(out
            .iter()
            .all(|l| l.text == "Found 12 items" && l.rect.0 == 120));
    }
    #[test]
    fn unseeded_times_need_both_colons_and_agreeing_readings() {
        for case in 0..4 {
            let (mut f, mut lines) = unseeded();
            if case == 0 {
                for y in 16..30 {
                    f.data[(320 * y + 40) * 4..(320 * y + 50) * 4].fill(0);
                }
            }
            let original = lines.clone();
            repair_with(&f, &mut lines, |r, mode| {
                assert_ne!(case, 0, "one colon is missing");
                let result = if r.2 < 90 {
                    match case {
                        1 if mode == Focus::Row => "17:22:21",
                        2 => "17:91:00",
                        _ => "17:22:27",
                    }
                } else if case == 3 {
                    "17:22:27 Found 13 items"
                } else {
                    "17:22:21 Found 12 items"
                };
                Some(result.to_owned())
            });
            assert_eq!(lines, original);
        }
    }
    #[test]
    fn missing_and_truncated_clocks_are_read_but_only_messages_are_drawn() {
        let (f, mut lines) = sample(4);
        let times = ["09:45:02", "09:45:07", "09:45:10", "09:45:24"];
        let mut calls = 0;
        repair_with(&f, &mut lines, |r, mode| {
            calls += 1;
            let t = times[((r.1 - 16) / 32) as usize];
            if r.2 < 90 {
                return Some(t.to_owned());
            }
            let stamp = if r.1 == 16 && mode == Focus::Row {
                "@9:45:02"
            } else {
                t
            };
            Some(format!("{stamp} Found 12 items"))
        });
        assert_eq!(calls, 6);
        for (line, time) in lines.iter().zip(times) {
            assert_eq!(line.text, format!("{time} Found 12 items"));
            assert_eq!(line.rect.0, 20);
        }
        let out = crate::terminal::extract(&f, &mut lines, |_| None);
        assert!(lines.is_empty());
        assert_eq!(out.len(), 4);
        assert!(out
            .iter()
            .all(|l| l.text == "Found 12 items" && l.rect.0 == 110 && l.cell.is_some()));
    }
    #[test]
    fn conflicting_digits_changed_messages_and_bad_clocks_are_not_used() {
        for bad in [
            "09:45:10 Found 13 items",
            "29:45:10 Found 12 items",
            "09:45:10 Found 12 items",
        ] {
            let (f, mut lines) = sample(4);
            let original = lines[2].clone();
            repair_with(&f, &mut lines, |r, _| {
                Some(
                    if r.1 == 80 {
                        if r.2 < 90 {
                            "09:45:11"
                        } else {
                            bad
                        }
                    } else {
                        "09:45:07 Found 12 items"
                    }
                    .into(),
                )
            });
            assert_eq!(lines[2], original);
            assert_eq!(lines[0].rect.0, 20);
        }
    }
    #[test]
    fn needs_a_clock_fragment_aligned_neighbors_and_a_visible_gap() {
        for case in 0..4 {
            let (mut f, mut lines) = sample(4);
            match case {
                0 => lines.truncate(3),
                1 => lines
                    .iter_mut()
                    .for_each(|l| l.text = "Found 12 items".into()),
                2 => lines[2].rect.0 += 16,
                _ => f.data[(16 * 320 + 99) * 4..(16 * 320 + 110) * 4].fill(220),
            }
            let original = lines.clone();
            repair_with(&f, &mut lines, |_, _| panic!("unconfirmed column"));
            assert_eq!(lines, original);
        }
    }
    #[test]
    fn rereading_clocks_is_bounded_and_isolated_hits_are_discarded() {
        let (f, mut lines) = sample(20);
        let original = lines.clone();
        let mut calls = 0;
        repair_with(&f, &mut lines, |_, _| {
            calls += 1;
            (calls == 1).then(|| "09:45:04 Found 12 items".to_owned())
        });
        assert_eq!(calls, 12);
        assert_eq!(lines, original);
    }
}
