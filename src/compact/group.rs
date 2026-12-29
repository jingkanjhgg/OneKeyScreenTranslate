//! Share exact token prefixes within one request group. Histories are
//! paths of slot indexes, so attention never crosses from one suffix into
//! another. Drop all paths before the next group. Completed replies are
//! delivered one at a time without waiting for the longest line.
use super::{
    gpu::R,
    infer::{Model, Step},
    text::END,
    worker::Req,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};
struct Line {
    req: Req,
    ids: Vec<u32>,
    path: Vec<u16>,
    out: Vec<u32>,
    finished: bool,
}
impl Line {
    fn send(&mut self, v: Result<String, String>) {
        if !self.finished {
            let _ = self.req.tx.send(v);
            self.finished = true;
        }
    }
    fn take(&mut self, m: &Model, next: u32) {
        if self.req.done() {
            self.finished = true;
        } else if matches!(next, END | 120001 | 120006 | 120007 | 120000) {
            self.send(
                m.tok
                    .output(&self.out)
                    .map_err(|_| "模型未返回完整的中文。".into()),
            );
        } else if self.out.len() + 1 >= self.req.max as usize
            || self.out.len() + self.ids.len() + 1 >= 1536
        {
            self.send(Err("译文过长，请分段翻译。".into()));
        } else {
            self.out.push(next)
        }
    }
}
struct Plan {
    lines: Vec<Line>,
    order: Vec<(usize, usize)>,
    trie: HashMap<(u16, u32), u16>,
    reserved: usize,
}
// Slot ids are paths, not contiguous ranges. A prefix may still be used
// by another request after its first owner has completed. Rebuild a free
// list from *all* live paths only if the append-only pool overflows.
fn unused<'a>(cap: usize, paths: impl Iterator<Item = &'a [u16]>, free: &mut Vec<u16>) {
    let mut marked = vec![false; cap];
    for path in paths {
        for &slot in path {
            marked[slot as usize] = true;
        }
    }
    free.clear();
    free.extend((0..cap).rev().filter(|&j| !marked[j]).map(|j| j as u16));
}
fn replay_capacity(prompt: usize, limit: u32) -> usize {
    (prompt + limit as usize)
        .next_multiple_of(32)
        .clamp(super::SCREEN_CONTEXT as usize, 1536)
}
impl Plan {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            order: Vec::new(),
            trie: HashMap::new(),
            reserved: 0,
        }
    }
    fn add(&mut self, mut line: Line, cap: usize) -> Result<(), Line> {
        let index = self.lines.len();
        let first = self.order.len();
        // Never share the terminal token. Every request must sample its own output.
        line.path.clear();
        let mut parent = u16::MAX;
        let mut common = 0;
        for &tok in line.ids.iter().take(line.ids.len() - 1) {
            if let Some(&slot) = self.trie.get(&(parent, tok)) {
                line.path.push(slot);
                common += 1;
                parent = slot;
            } else {
                break;
            }
        }
        let reserve = (line.req.max as usize / 7 + 7).clamp(18, 52);
        if first + line.ids.len() - common + self.reserved + reserve > cap && index != 0 {
            return Err(line);
        }
        self.reserved += reserve;
        for (j, &tok) in line.ids.iter().enumerate().skip(common) {
            let id = self.order.len() as u16;
            self.trie.insert((parent, tok), id);
            self.order.push((index, j));
            line.path.push(id);
            parent = id;
        }
        self.lines.push(line);
        Ok(())
    }
    fn process(&mut self, m: &mut Model, cap: usize) -> R<()> {
        let mut more = Vec::new();
        for line in &self.lines {
            more.extend_from_slice(&line.ids);
            m.tok.related(&line.req.prompt, &mut more)?;
        }
        m.resize(cap as u32)?;
        m.activate(more)?;
        let mut used = self.order.len();
        let mut free = Vec::new();
        for chunk in self.order.chunks(64) {
            if self.lines.iter().all(|l| l.req.done()) {
                for l in &mut self.lines {
                    l.finished = true;
                }
                return Ok(());
            }
            let mut sample = Vec::new();
            let steps = chunk
                .iter()
                .map(|&(n, j)| {
                    let line = &self.lines[n];
                    let last = j + 1 == line.ids.len();
                    if last {
                        sample.push(n)
                    }
                    Step {
                        id: line.ids[j],
                        path: &line.path[..=j],
                        sample: last,
                    }
                })
                .collect::<Vec<_>>();
            let picked = m.step(&steps)?;
            for (i, next) in sample.into_iter().zip(picked) {
                self.lines[i].take(m, next)
            }
        }
        loop {
            let mut live = Vec::new();
            for (i, line) in self.lines.iter_mut().enumerate() {
                if line.req.done() {
                    line.finished = true;
                }
                if !line.finished {
                    live.push(i)
                }
            }
            if live.is_empty() {
                break;
            }
            if used + live.len() > cap {
                if free.len() < live.len() {
                    unused(
                        cap,
                        live.iter().map(|&i| self.lines[i].path.as_slice()),
                        &mut free,
                    );
                    if free.len() < live.len() {
                        return Err("group capacity".into());
                    }
                    used = cap;
                }
                for &i in &live {
                    self.lines[i].path.push(free.pop().unwrap());
                }
            } else {
                for &i in &live {
                    self.lines[i].path.push(used as u16);
                    used += 1;
                }
            }
            let steps = live
                .iter()
                .map(|&n| {
                    let l = &self.lines[n];
                    Step {
                        id: *l.out.last().unwrap(),
                        path: &l.path,
                        sample: true,
                    }
                })
                .collect::<Vec<_>>();
            let picked = m.step(&steps)?;
            for (i, next) in live.into_iter().zip(picked) {
                self.lines[i].take(m, next)
            }
        }
        Ok(())
    }
}
pub fn worker(m: &mut Model, rx: Receiver<Option<Req>>) {
    let mut backlog = VecDeque::new();
    let mut forced = VecDeque::<Line>::new();
    let mut last_bulk: Option<Instant> = None;
    let mut exiting = false;
    let standard = super::SMALL_CONTEXT as usize;
    let wide = super::SCREEN_CONTEXT as usize;
    while !exiting {
        let mut plan = Plan::new();
        let is_retry = !forced.is_empty();
        let mut cap = standard;
        let mut bulk = false;
        if let Some(req) = forced.pop_front() {
            cap = replay_capacity(req.ids.len(), req.req.max);
            let _ = plan.add(req, cap);
        } else {
            while backlog.len() < 32 {
                let v = if backlog.is_empty() {
                    rx.recv().ok()
                } else if backlog.len() == 1 {
                    rx.recv_timeout(Duration::from_micros(200)).ok()
                } else {
                    rx.try_recv().ok()
                };
                let Some(Some(req)) = v else {
                    if v.is_some() || backlog.is_empty() {
                        exiting = true;
                    }
                    break;
                };
                if req.done() {
                    continue;
                }
                match m.tok.prompt(&req.prompt) {
                    Ok(ids) if ids.len() < 1536 => backlog.push_back(Line {
                        req,
                        ids,
                        path: Vec::new(),
                        out: Vec::new(),
                        finished: false,
                    }),
                    _ => {
                        let _ = req
                            .tx
                            .send(Err("这段文字过长或无法识别，请分段翻译。".into()));
                    }
                }
            }
            if exiting || backlog.is_empty() {
                break;
            }
            // Finish a burst in the same pool. Repeated driver allocation
            // between one preview line and the rest of the frame can be
            // slower than translating them. An isolated request uses the
            // small pool again once the burst has stopped.
            bulk = backlog.len() > 4
                || last_bulk.is_some_and(|t| t.elapsed() < Duration::from_millis(125));
            if bulk {
                cap = wide
            }
            while plan.lines.len() < super::MAX_BATCH {
                let Some(line) = backlog.pop_front() else {
                    break;
                };
                if line.req.done() {
                    continue;
                }
                // The previous head may have been cancelled while waiting.
                // Size the pool from the first prompt we actually accept.
                let reserve = (line.req.max as usize / 5).clamp(28, 64);
                if plan.lines.is_empty() && line.ids.len() + reserve > cap {
                    cap = if line.ids.len() + 25 <= wide {
                        wide
                    } else {
                        replay_capacity(line.ids.len(), line.req.max)
                    };
                }
                if let Err(l) = plan.add(line, cap) {
                    backlog.push_front(l);
                    break;
                }
            }
        }
        if plan.lines.is_empty() {
            continue;
        }
        if let Err(err) = plan.process(m, cap) {
            // If actual generation exceeded the shared pool, replay only
            // unfinished requests. Reserve space for the entire allowed
            // output of that one request (up to the 1,536-token limit).
            // A device failure must not reuse buffers from a failed submission.
            let recoverable = matches!(
                err.to_string().as_str(),
                "group capacity" | "vocab capacity"
            );
            for mut l in plan.lines {
                if l.finished || l.req.done() {
                    continue;
                }
                if !is_retry && recoverable {
                    l.out.clear();
                    l.path.clear();
                    forced.push_back(l);
                } else {
                    l.send(Err(
                        "轻量模式计算失败，请分段翻译或在设置中选择其他翻译方式。".into(),
                    ))
                }
            }
            if !recoverable {
                return;
            }
        }
        if bulk {
            last_bulk = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_unreferenced_slots_can_be_reused() {
        let mut free = vec![0, 1, 2];
        let paths: [&[u16]; 2] = [&[0, 1, 2, 5], &[0, 1, 4, 6]];
        unused(8, paths.into_iter(), &mut free);
        assert_eq!(free, vec![7, 3]);
        unused(8, paths.into_iter().skip(1), &mut free);
        assert_eq!(free, vec![7, 5, 3, 2]);
    }
    #[test]
    fn replay_reserves_requested_output_up_to_the_context_limit() {
        assert_eq!(
            replay_capacity(150, 200),
            crate::compact::SCREEN_CONTEXT as usize
        );
        for input in [64, 200, 704, 1024, 1535] {
            for max in [32, 80, 512, 1024] {
                let cap = replay_capacity(input, max);
                assert!(((input + max as usize).min(1536)..=1536).contains(&cap));
                assert_eq!(cap % 32, 0);
            }
        }
    }
}
