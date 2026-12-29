// Keep a native OCR handle on the thread that created it. Share neither
// handles nor mutable recognition buffers between independent page strips.
use super::{ocr_scale, Frame, Line, Reader, Result};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

struct Job {
    image: Frame,
    scale: (i32, i32),
    reply: mpsc::Sender<Result<Vec<Line>>>,
}

pub(super) struct Helper {
    queue: Option<mpsc::SyncSender<Job>>,
    thread: Option<thread::JoinHandle<()>>,
    ready: Arc<AtomicBool>,
}
impl Helper {
    fn start(root: &Path, lang: usize, backup: super::Secondary) -> Option<Self> {
        let root = root.to_owned();
        let (queue, jobs) = mpsc::sync_channel::<Job>(1);
        let ready = Arc::new(AtomicBool::new(false));
        let loaded = ready.clone();
        let thread = thread::Builder::new()
            .spawn(move || {
                let Ok(mut reader) = Reader::with_backup(&root, lang, backup) else {
                    return;
                };
                loaded.store(true, Ordering::Release);
                while let Ok(job) = jobs.recv_timeout(Duration::from_secs(6)) {
                    let _ = job.reply.send(reader.raster(&job.image, false, job.scale));
                }
            })
            .ok()?;
        Some(Self {
            queue: Some(queue),
            thread: Some(thread),
            ready,
        })
    }
}
impl Drop for Helper {
    fn drop(&mut self) {
        self.queue.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lanes(cores: usize, free_mib: u64) -> usize {
    match (cores, free_mib) {
        (16.., 6144..) => 4,
        (12.., 4608..) => 3,
        (8.., 3072..) => 2,
        _ => 1,
    }
}
pub(super) fn capacity() -> usize {
    let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem.dwLength = std::mem::size_of_val(&mem) as u32;
    if unsafe { GlobalMemoryStatusEx(&mut mem) } == 0 {
        return 1;
    }
    lanes(
        thread::available_parallelism().map_or(1, usize::from),
        mem.ullAvailPhys >> 20,
    )
}

// A screen may contain a photograph, a chat bubble or nested controls.
// Only split text with long blank horizontal gutters. A compact list
// may have a scrollbar in the outer 16 pixels. Require the entire row
// to repeat in that case, including the exact scrollbar pixels.
// Count contrast transitions so that a blank lower half gets no worker.
fn screen_bands(f: &Frame, count: usize, cold: bool) -> Vec<(i32, i32)> {
    let (_, _, w, h) = f.area;
    let pixels = i64::from(w) * i64::from(h);
    let compact = pixels < 640_000;
    if count < 2
        || !(110_000..=12_000_000).contains(&pixels)
        || (if compact {
            w < 360 || h < 170
        } else {
            w < 640 || h < 480
        })
    {
        return vec![];
    }
    let gap = if compact { 12 } else { 16 };
    let stride = 4 * w as usize;
    let mut cuts = vec![];
    let mut columns = 0;
    let mut filled = 0;
    let (mut flat, mut top, mut ink, mut sparse, mut cost) = (0, 0, 0, 0, 0i64);
    for (y, row) in f.data.chunks_exact(stride).enumerate() {
        if row[..stride - 4] == row[4..]
            || compact
                && y > 0
                && row[64..stride - 68] == row[68..stride - 64]
                && row == &f.data[(y - 1) * stride..y * stride]
        {
            flat += 1;
            continue;
        }
        if flat >= gap {
            if y as i32 - flat - top > 180 {
                return vec![];
            }
            if ink > 0 {
                cuts.push((y as i32 - flat / 2, cost));
            }
            top = y as i32;
        }
        flat = 0;
        ink += 1;
        let mut prev = row[1];
        let mut edges = 0;
        let (mut last_edge, mut split) = (0, None);
        for (j, pixel) in row.chunks_exact(4).step_by(3).enumerate() {
            if prev.abs_diff(pixel[1]) > 28 {
                // Keep the full layout for side-by-side labels. A small
                // isolated strip can mistake an avatar or a clock for text.
                if compact && edges >= 4 && (j - last_edge) * 12 > w as usize {
                    split.get_or_insert(edges);
                }
                last_edge = j;
                edges += 1;
            }
            prev = pixel[1];
        }
        if split.is_some_and(|n| edges - n >= 8) {
            columns += 1;
            if columns >= 3 {
                return vec![];
            }
        }
        if edges < 8 {
            sparse += 1;
            // A wide, contrasting fill with few edges usually belongs to
            // a button or message bubble. In a small isolated strip it can
            // become the dominant background, losing the text on top of it.
            // Keep the full page for color and layout analysis. Thin rules
            // and small list icons do not qualify.
            if compact && edges >= 2 && row[65].abs_diff(row[stride - 67]) < 12 {
                let shade = row[65];
                let span = row[65..stride - 64]
                    .iter()
                    .step_by(16)
                    .filter(|&&v| shade.abs_diff(v) > 28)
                    .count();
                if span * 28 >= w as usize {
                    filled += 1;
                    if filled >= 8 {
                        return vec![];
                    }
                }
            }
        }
        cost += edges;
    }
    let sparse_page = if compact {
        cuts.len() < 2 || ink < 52 || cost < 2000 || sparse * 5 >= ink * 4
    } else {
        cuts.len() < 5 || ink < 90 || cost < 3200 || sparse * 2 >= ink
    };
    if sparse_page || h - flat - top > 180 {
        return vec![];
    }
    let mut bands = vec![];
    let mut start = 0;
    for i in 1..count {
        // On the first scan the primary reader is already available while
        // the helpers still need to load language data.
        let target = if cold {
            cost * 3 / 5 + cost * 2 * (i - 1) as i64 / (5 * (count - 1) as i64)
        } else {
            cost * i as i64 / count as i64
        };
        if let Some(&(cut, _)) = cuts.iter().min_by_key(|(_, c)| (target - c).abs()) {
            if cut >= start + 64 && h >= cut + 64 {
                bands.push((start, cut));
                start = cut;
            }
        }
    }
    bands.push((start, h));
    bands
}

// Keep the original phase for the 32-row color grid and the 3:2 or 2:3
// resampling grid. Pad with the first blank row instead of adjacent text.
fn strip(f: &Frame, (a, b): (i32, i32), scale: (i32, i32)) -> Frame {
    let w = f.area.2;
    let align = if scale.1 == 3 { 96 } else { 32 };
    let y = a - a % align;
    let stride = w as usize * 4;
    let source = &f.data[a as usize * stride..b as usize * stride];
    let mut data = Vec::with_capacity((b - y) as usize * stride);
    for _ in y..a {
        data.extend_from_slice(&source[..stride]);
    }
    data.extend_from_slice(source);
    Frame {
        area: (0, y, w, b - y),
        data,
    }
}

impl Reader {
    pub(super) fn read_complete(&mut self, f: &Frame) -> Result<Vec<Line>> {
        if self.lang <= 1 && f.area.3 >= 170 {
            let compact = i64::from(f.area.2) * i64::from(f.area.3) < 640_000;
            let limit = self.available_readers();
            let count = if compact { limit.min(3) } else { limit };
            let mut bands = screen_bands(f, count, !compact && self.helpers.is_empty());
            if bands.len() > 1 {
                // On compact panels even a full scan costs less than loading
                // language data. Never queue a strip behind a cold reader.
                if compact {
                    let ready = self
                        .helpers
                        .iter()
                        .take_while(|h| h.ready.load(Ordering::Acquire))
                        .count();
                    if ready == self.helpers.len() && bands.len() > ready + 1 {
                        self.helpers.extend(Helper::start(
                            &self.directory,
                            self.lang,
                            self.backup.clone(),
                        ));
                    }
                    if bands.len() > ready + 1 {
                        bands = screen_bands(f, ready + 1, false);
                        if bands.len() <= 1 {
                            return self.read_raw(f);
                        }
                    }
                }
                let root = self.directory.clone();
                if let Some(rows) = self.read_bands(&root, f, &bands) {
                    return Ok(rows);
                }
            }
        }
        self.read_raw(f)
    }
    pub(super) fn available_readers(&mut self) -> usize {
        // Each worker would decompress a full set of language models.
        if self.single_reader {
            return 1;
        }
        let limit = capacity();
        self.helpers
            .retain(|h| h.thread.as_ref().is_some_and(|t| !t.is_finished()));
        self.helpers.truncate(limit - 1);
        // Avoid decompressing several language packs simultaneously. Grow
        // by one helper per dense page and release idle readers independently.
        limit.min(self.helpers.len() + 2)
    }

    // On allocation, startup, recognition or idle-timeout failures, the
    // caller falls back to one complete pass with the primary reader.
    pub(super) fn read_bands(
        &mut self,
        root: &Path,
        f: &Frame,
        bands: &[(i32, i32)],
    ) -> Option<Vec<Line>> {
        let scale = ocr_scale(f.area.2, f.area.3);
        while self.helpers.len() < bands.len() - 1 {
            self.helpers
                .push(Helper::start(root, self.lang, self.backup.clone())?);
        }
        let mut pending = Vec::with_capacity(bands.len() - 1);
        for (&band, helper) in bands[1..].iter().zip(&self.helpers) {
            let image = strip(f, band, scale);
            let (reply, rx) = mpsc::channel();
            pending.push((image.area.1, rx));
            helper
                .queue
                .as_ref()?
                .try_send(Job {
                    image,
                    scale,
                    reply,
                })
                .ok()?;
        }
        let mut lines = self.raster(&strip(f, bands[0], scale), false, scale).ok()?;
        for (origin, rx) in pending {
            for mut line in rx.recv().ok()?.ok()? {
                line.rect.1 += origin;
                lines.push(line);
            }
        }
        Some(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn leave_headroom_for_model_and_other_apps() {
        assert_eq!(lanes(32, 3071), 1);
        assert_eq!(lanes(4, 12000), 1);
        assert_eq!(lanes(8, 6000), 2);
        assert_eq!(lanes(12, 4608), 3);
        assert_eq!(lanes(24, 24000), 4);
    }
    #[test]
    fn dense_pages_need_visible_gutters_and_full_coverage() {
        let mut f = Frame {
            area: (0, 0, 900, 800),
            data: vec![255; 900 * 800 * 4],
        };
        assert!(screen_bands(&f, 4, false).is_empty());
        for y in 0..800 {
            if y % 60 >= 24 {
                continue;
            }
            for x in (24..620).step_by(6) {
                f.data[4 * (y * 900 + x) + 1] = 0;
            }
        }
        for cold in [true, false] {
            let bands = screen_bands(&f, 4, cold);
            assert!(bands.len() >= 2 && bands.len() <= 4);
            assert_eq!(bands[0].0, 0);
            assert_eq!(bands.last().unwrap().1, 800);
            for pair in bands.windows(2) {
                assert_eq!(pair[0].1, pair[1].0);
                assert!(pair[0].1 % 60 > 30);
            }
        }
        for y in 0..800 {
            f.data[4 * y * 900 + 1] = 0;
        }
        assert!(screen_bands(&f, 4, false).is_empty());
    }
    #[test]
    fn compact_bubbles_keep_the_page_background() {
        let mut f = Frame {
            area: (0, 0, 660, 380),
            data: vec![245; 660 * 380 * 4],
        };
        for y in 0..380 {
            if (y % 60) < 20 {
                for x in (24..240).step_by(6) {
                    f.data[4 * (y * 660 + x) + 1] = 0;
                }
            }
        }
        assert!(screen_bands(&f, 3, false).len() > 1);
        for y in 92..108 {
            for x in 370..603 {
                f.data[4 * (y * 660 + x) + 1] = 85;
            }
        }
        assert!(screen_bands(&f, 3, false).is_empty());
    }
    #[test]
    fn a_scrollbar_may_cross_a_gap_but_a_changing_edge_may_not() {
        let mut f = Frame {
            area: (0, 0, 480, 300),
            data: vec![255; 480 * 300 * 4],
        };
        for y in 0..300 {
            for x in (27..255).step_by(6) {
                if y % 55 < 22 {
                    f.data[4 * (y * 480 + x) + 1] = 14;
                }
            }
            f.data[4 * (y * 480 + 474) + 1] = 50;
        }
        assert_eq!(screen_bands(&f, 2, false).len(), 2);
        let mut split = f.clone();
        for y in 4..15 {
            for x in (402..459).step_by(6) {
                split.data[4 * (y * 480 + x) + 1] = 0;
            }
        }
        assert!(screen_bands(&split, 2, false).is_empty());
        for y in 0..300 {
            f.data[4 * (y * 480 + 474) + 1] = (y % 4) as u8;
        }
        assert!(screen_bands(&f, 2, false).is_empty());
    }
    #[test]
    fn high_dpi_strip_preserves_phase_without_leaking_the_previous_line() {
        let mut f = Frame {
            area: (0, 0, 10, 220),
            data: vec![255; 10 * 220 * 4],
        };
        f.data[103 * 40] = 0;
        f.data[155 * 40] = 0;
        let part = strip(&f, (118, 204), (2, 3));
        assert_eq!(part.area, (0, 96, 10, 108));
        assert_eq!(part.data.len(), 108 * 40);
        assert_eq!(part.data[(155 - 96) * 40], 0);
        assert_eq!(part.data[(103 - 96) * 40], 255);
    }
}
