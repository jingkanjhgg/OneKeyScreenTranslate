use crate::{
    config::Config,
    engine::{Engine, Server},
    translate,
    vision::{reading_order, Frame, Line, Reader},
    Result,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Mutex,
    },
    thread,
};

pub enum Work {
    Screen(Arc<Frame>),
    Browser(Arc<Frame>, usize),
    Typed(String),
    Check,
}
pub struct Task {
    pub id: u64,
    pub config: Config,
    pub work: Work,
}
pub enum Message {
    Text(String),
    Lines(Vec<Line>),
    Done(Result<String>),
    Status(&'static str),
}
enum Command {
    Run(Task),
    Prepare {
        id: u64,
        lang: Option<usize>,
        model: Option<String>,
    },
    Notify(Box<dyn Fn() + Send>),
    Standby,
    Shutdown,
}
pub struct Worker {
    tx: Sender<Command>,
    thread: Option<thread::JoinHandle<()>>,
    closing: Arc<AtomicBool>,
    cache_writes: Arc<Mutex<()>>,
    pub rx: Receiver<(u64, Message)>,
    pub epoch: Arc<AtomicU64>,
}
impl Worker {
    pub fn start(root: PathBuf) -> Self {
        Self::start_with_cache(root, None)
    }
    pub fn start_persistent(root: PathBuf) -> Self {
        Self::start_with_cache(root, crate::cache::default_disk_dir())
    }
    fn start_with_cache(root: PathBuf, cache_dir: Option<PathBuf>) -> Self {
        let (tx, input) = mpsc::channel();
        let (output, rx) = mpsc::channel();
        let epoch = Arc::new(AtomicU64::new(0));
        let gen = epoch.clone();
        let cache_writes = Arc::new(Mutex::new(()));
        let writes = cache_writes.clone();
        let closing = Arc::new(AtomicBool::new(false));
        let shutdown = closing.clone();
        let thread = thread::spawn(move || {
            let mut state = Pipeline {
                closing: shutdown,
                root,
                ocr: None,
                engine: None,
                loading: None,
                settings: None,
                cache: cache_dir
                    .map(crate::cache::Memory::with_disk)
                    .unwrap_or_default(),
                browser: None,
            };
            let mut notify = None;
            loop {
                // A user may leave the editor without pressing Translate.
                // Unclaimed model loads have a short lifetime even if the
                // window stays open. A running translation never times out here.
                let next = if state.loading.is_some() {
                    match input.recv_timeout(std::time::Duration::from_secs(15)) {
                        Ok(cmd) => cmd,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            state.loading = None;
                            continue;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    let Ok(cmd) = input.recv() else { break };
                    cmd
                };
                let t = match next {
                    Command::Run(task) => task,
                    Command::Prepare { id, lang, model } => {
                        if gen.load(Ordering::Acquire) == id {
                            if let Some(model) = model {
                                state.prepare_model(&model);
                            }
                            if let Some(lang) = lang
                                .filter(|l| state.ocr.as_ref().map(Reader::language) != Some(*l))
                            {
                                // A failed warm-up is retried on the real request,
                                // where the error can be shown to the user.
                                state.ocr = Reader::new(&state.root, lang).ok();
                            }
                        }
                        continue;
                    }
                    Command::Notify(wake) => {
                        notify = Some(wake);
                        continue;
                    }
                    Command::Standby => {
                        let had_buffers = state.engine.is_some()
                            || state.loading.is_some()
                            || state.ocr.is_some();
                        state.cache.flush();
                        state.loading = None;
                        state.engine = None;
                        state.ocr = None;
                        state.browser = None;
                        if had_buffers {
                            reclaim_free_heaps();
                        }
                        continue;
                    }
                    Command::Shutdown => {
                        state.cache.flush();
                        break;
                    }
                };
                let id = t.id;
                let current = || gen.load(Ordering::Acquire) == id;
                if !current() {
                    continue;
                }
                let emit = |m| {
                    if current() && output.send((id, m)).is_ok() {
                        if let Some(wake) = &notify {
                            wake();
                        }
                    }
                };
                let result = state.run(t, &gen, &writes, &emit);
                emit(Message::Done(result));
            }
        });
        Self {
            tx,
            rx,
            epoch,
            cache_writes,
            thread: Some(thread),
            closing,
        }
    }
    pub fn submit(&self, task: Task) -> Result<()> {
        self.tx
            .send(Command::Run(task))
            .map_err(|_| "翻译服务已退出。请重新打开软件。".into())
    }
    pub fn on_output(&self, wake: impl Fn() + Send + 'static) {
        let _ = self.tx.send(Command::Notify(Box::new(wake)));
    }
    pub fn prepare_screen(&self, cfg: &Config, selecting: bool) {
        if cfg.local() && !cfg.remote_view {
            let _ = self.tx.send(Command::Prepare {
                id: self.epoch.load(Ordering::Acquire),
                lang: Some(cfg.lang),
                model: (!selecting && cfg.compact()).then(|| cfg.model_name().into()),
            });
        }
    }
    // Only the name of a bundled model crosses this boundary. No editor
    // contents, credentials, translation requests, or screen capture.
    pub fn prepare_manual(&self, cfg: &Config) {
        if cfg.compact() && cfg.lang <= 2 {
            let _ = self.tx.send(Command::Prepare {
                id: self.epoch.load(Ordering::Acquire),
                lang: None,
                model: Some(cfg.model_name().into()),
            });
        }
    }
    pub fn standby(&self) {
        let _ = self.tx.send(Command::Standby);
    }
    pub fn interrupt(&self) -> u64 {
        let _guard = self.cache_writes.lock().unwrap_or_else(|e| e.into_inner());
        self.epoch.fetch_add(1, Ordering::AcqRel) + 1
    }
}
// Ask the process heaps to decommit freed pages after the readers and
// device have gone away. Leave the working set of live allocations alone.
fn reclaim_free_heaps() {
    use windows_sys::Win32::System::{
        Memory::{HeapOptimizeResources, HeapSetInformation},
        SystemServices::{
            HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
        },
    };
    let info = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
        Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
        Flags: 0,
    };
    unsafe {
        HeapSetInformation(
            std::ptr::null_mut(),
            HeapOptimizeResources,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of_val(&info),
        );
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Both preview and the UI can exit immediately after the last reply.
        // Let the owning thread destroy the OCR reader before DLL teardown.
        self.closing.store(true, Ordering::Release);
        self.interrupt();
        let _ = self.tx.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// Loading a model does not depend on a particular screenshot. Keep at most
// one launch across rapid frame changes. Shutdown, standby and changing
// models cancel and join it. The launch thread never holds any user text.
struct ModelLoad {
    model: String,
    stop: Arc<AtomicU64>,
    thread: Option<thread::JoinHandle<()>>,
    ready: Receiver<Result<Engine>>,
}
impl ModelLoad {
    fn start(root: PathBuf, model: &str) -> Option<Self> {
        let (send, ready) = mpsc::channel();
        let stop = Arc::new(AtomicU64::new(0));
        let epoch = stop.clone();
        let name = model.to_owned();
        let thread = thread::Builder::new()
            .spawn(move || {
                let _ = send.send(Engine::launch_model(&root, &epoch, 0, &name));
            })
            .ok()?;
        Some(Self {
            model: model.into(),
            stop,
            thread: Some(thread),
            ready,
        })
    }
    fn wait(&self, gen: &AtomicU64, id: u64) -> Result<Option<Engine>> {
        while gen.load(Ordering::Acquire) == id {
            match self
                .ready
                .recv_timeout(std::time::Duration::from_millis(25))
            {
                Ok(r) => return r.map(Some),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("本机翻译启动中断".into()),
            }
        }
        Ok(None)
    }
}
impl Drop for ModelLoad {
    fn drop(&mut self) {
        self.stop.store(1, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
struct Pipeline {
    closing: Arc<AtomicBool>,
    root: PathBuf,
    ocr: Option<Reader>,
    engine: Option<Engine>,
    loading: Option<ModelLoad>,
    settings: Option<Config>,
    cache: crate::cache::Memory,
    browser: Option<crate::web::BrowserReader>,
}
impl Pipeline {
    fn prepare_model(&mut self, model: &str) {
        if self.engine.is_none() && self.loading.is_none() && self.cache.len() == 0 {
            self.loading = ModelLoad::start(self.root.clone(), model);
        }
    }
    fn run(
        &mut self,
        task: Task,
        gen: &Arc<AtomicU64>,
        writes: &Mutex<()>,
        emit: &impl Fn(Message),
    ) -> Result<String> {
        let mut settings = task.config;
        let check = matches!(task.work, Work::Check);
        if check {
            settings.glossary.clear();
        }
        let cfg = &settings;
        if !check
            && !self
                .settings
                .as_ref()
                .is_some_and(|old| old.same_translation(cfg))
        {
            self.cache.switch_bucket(crate::cache::bucket_id(cfg));
            self.settings = Some(cfg.clone())
        }
        if !cfg.local()
            || self
                .engine
                .as_mut()
                .is_some_and(|e| e.server.model != cfg.model_name() || !e.alive())
        {
            self.engine = None
        }
        if !cfg.local()
            || self
                .loading
                .as_ref()
                .is_some_and(|l| l.model != cfg.model_name())
        {
            self.loading = None;
        }
        let mut blocks = Vec::new();
        let mut text_parts = Vec::new();
        let screen = matches!(task.work, Work::Screen(_) | Work::Browser(..));
        let target = if let Work::Browser(_, hw) = &task.work {
            Some(*hw)
        } else {
            None
        };
        match task.work {
            Work::Screen(mut frame) | Work::Browser(mut frame, _) => {
                emit(Message::Status("正在读屏幕上的字…"));
                let page = target
                    .map(|hw| {
                        self.browser
                            .get_or_insert_with(crate::web::BrowserReader::new)
                            .scan(hw, &frame, cfg.lang)
                    })
                    .unwrap_or_default();
                let stopped = || {
                    gen.load(Ordering::Acquire) != task.id
                        || target.is_some() && crate::web::browser() != target
                };
                if stopped() {
                    return Err("请切回网页。".into());
                }
                let mut page = page;
                if !page.direct {
                    page.protect(&mut frame);
                    if frame.solid() {
                        if let Some(ocr) = &mut self.ocr {
                            ocr.forget_frame();
                        }
                        emit(Message::Lines(vec![]));
                        return Ok("还没看到外文，请滚动网页或换一页。".into());
                    }
                }
                // Cold start: OCR and loading the local model are independent.
                // A directly readable page may be entirely cached. Don't start
                // the model until a real translation is needed in that case.
                if (!page.direct || page.has_images()) && cfg.local() {
                    self.prepare_model(cfg.model_name());
                }
                let root = &self.root;
                blocks = {
                    let mut read = |frame, picture| {
                        if self.ocr.as_ref().map(Reader::language) != Some(cfg.lang) {
                            self.ocr = Some(Reader::new(root, cfg.lang)?);
                        }
                        let ocr = self.ocr.as_mut().unwrap();
                        ocr.set_single_reader(cfg.compact());
                        if picture {
                            ocr.read_picture(root, frame)
                        } else {
                            ocr.read_screen(frame)
                        }
                    };
                    let lines = if page.direct {
                        if page.has_images() {
                            preview(&page.lines, &self.cache, cfg, emit);
                            emit(Message::Status("正在识别网页图片…"));
                            page.read_images(&frame, |crop| {
                                if stopped() {
                                    return Err("请切回网页。".into());
                                }
                                read(crop, true)
                            })?;
                        } else if let Some(ocr) = &mut self.ocr {
                            ocr.forget_frame();
                        }
                        emit(Message::Status("已读取网页原文"));
                        page.lines
                    } else {
                        read(frame, false)?
                    };
                    if stopped() {
                        return Err("请切回网页。".into());
                    }
                    lines
                };
                if gen.load(Ordering::Acquire) != task.id {
                    return Ok(String::new());
                }
                reading_order(&mut blocks);
                if blocks.is_empty() {
                    emit(Message::Lines(blocks));
                    return Ok("还没看到外文，请滚动网页或换一页。".into());
                }
            }
            Work::Check => text_parts.push("Please open the settings window."),
            Work::Typed(ref s) => {
                if s.trim().is_empty() {
                    return Err("请先输入外文。".into());
                }
                if s.chars().count() > 16000 {
                    return Err("一次最多翻译 16000 字，请分几次翻译。".into());
                }
                text_parts = translation_parts(s, cfg);
            }
        }
        let pieces = if screen {
            let context = translate::PageContext::new(&blocks);
            (0..blocks.len())
                .map(|i| screen_piece(&context, &blocks, i, cfg, &self.cache))
                .collect()
        } else {
            manual_pieces(&text_parts, cfg)
        };
        let mut pending = vec![];
        let mut seen = HashSet::new();
        let mut count_text = 0;
        let mut probe = check.then(crate::cache::Memory::default);
        let cache = probe.as_mut().unwrap_or(&mut self.cache);
        for piece in &pieces {
            if piece.original.trim().is_empty() {
                continue;
            }
            count_text += 1;
            if piece.fixed().is_some() {
                continue;
            }
            let text = piece.key();
            if !seen.insert(text) || cache.touch(text) {
                continue;
            }
            if let Some(known) = translate::known(text, cfg).filter(|_| !check) {
                cache.insert_ephemeral(text.to_owned(), known);
            } else {
                pending.push(text.to_owned());
            }
        }
        if screen {
            prioritize_pending(&blocks, &mut pending);
        }
        let publish = |cache: &crate::cache::Memory| {
            if screen {
                emit(Message::Lines(
                    blocks
                        .iter()
                        .zip(&pieces)
                        .filter_map(|(b, p)| translated_line(b, p.original, p.lookup(cache)?))
                        .collect(),
                ));
            } else {
                emit(Message::Text(
                    pieces
                        .iter()
                        .map(|p| p.lookup(cache).unwrap_or(p.original))
                        .collect(),
                ))
            }
        };
        let count = pending.len();
        // If any part is already visible, start all slots immediately.
        let quick_start = cfg.local() && count >= 12 && count == count_text;
        if !check {
            publish(cache)
        }
        if count == 0 {
            return Ok("翻译完成".into());
        }
        let mut remote;
        let server = if cfg.local() {
            // A replacement text can reuse an in-progress launch. Start
            // only after a cache miss and keep the explicit check separate.
            if self.engine.is_none() && self.loading.is_none() && cfg.compact() && !check {
                self.loading = ModelLoad::start(self.root.clone(), cfg.model_name());
            }
            if let Some(load) = self.loading.as_ref() {
                emit(Message::Status("正在准备本机翻译，请稍等…"));
                let result = load.wait(gen, task.id);
                if matches!(result, Ok(None)) {
                    return Ok(String::new());
                }
                self.loading = None;
                self.engine = result?;
            }
            if !self.engine.as_mut().is_some_and(|e| e.alive()) {
                emit(Message::Status("正在准备本机翻译，请稍等…"));
                self.engine = Some(Engine::launch_model(
                    &self.root,
                    gen,
                    task.id,
                    cfg.model_name(),
                )?);
            }
            &mut self.engine.as_mut().unwrap().server
        } else {
            remote = Server::remote(cfg)?;
            &mut remote
        };
        server.cancel_on_exit(self.closing.clone());
        if cfg.compact() {
            server.bind_local_job(gen.clone(), task.id);
        }
        let cancelled = || gen.load(Ordering::Acquire) != task.id;
        // Serialize the epoch check and in-memory write with interrupt().
        // Network requests, publishing and disk I/O stay outside the lock.
        let begin_write = || {
            let guard = writes.lock().unwrap_or_else(|e| e.into_inner());
            (!cancelled()).then_some(guard)
        };
        let mut missed = 0;
        let mut done = 0;
        emit(Message::Status("正在翻译…"));
        if cfg.local() && count > 1 {
            let mut last = None;
            let mut failure = None;
            // A single paragraph needs only a few simultaneous sentences.
            // Keep larger screen batches and multi-line documents unchanged.
            let mut paragraph;
            let server = if cfg.compact() && !screen && count > 4 && !text_parts.contains(&"\r\n") {
                paragraph = server.clone();
                paragraph.slots = 4;
                &paragraph
            } else {
                &*server
            };
            let lead = prioritize_first_result(&mut pending, server.slots, quick_start);
            translate::stream_local(server, cfg, &pending, lead, cancelled, |text, value| {
                let Some(guard) = begin_write() else { return };
                done += 1;
                match value {
                    Ok(answer) => {
                        if screen {
                            cache.insert(text, answer);
                        } else {
                            cache.insert_ephemeral(text, answer);
                        }
                    }
                    Err(e) => {
                        failure = Some(e);
                        missed += 1;
                    }
                }
                drop(guard);
                let now = std::time::Instant::now();
                let interval = if screen && count <= 12 { 40 } else { 110 };
                if done == count
                    || last.is_none_or(|t| now.duration_since(t).as_millis() >= interval)
                {
                    publish(cache);
                    last = Some(now);
                }
            });
            if cancelled() {
                return Ok(String::new());
            }
            if missed == count {
                return Err(failure.unwrap_or_else(|| "本机翻译未返回结果。".into()));
            }
        } else {
            for batch in pending.chunks(if cfg.mode == crate::config::Profile::Chat {
                12
            } else {
                4
            }) {
                if cancelled() {
                    return Ok(String::new());
                }
                let response = translate::batch(server, cfg, batch);
                let Some(guard) = begin_write() else {
                    return Ok(String::new());
                };
                let update = match response {
                    Ok(rows) => rows,
                    Err(e) if e.starts_with("部分文字") => HashMap::new(),
                    Err(e) => {
                        drop(guard);
                        publish(cache);
                        return Err(e);
                    }
                };
                missed += batch.len() - update.len();
                cache.extend(update, !screen);
                drop(guard);
                done += batch.len();
                if screen || done == count || done <= 12 || done % 12 == 0 {
                    publish(cache)
                }
            }
        }
        if screen && !cancelled() {
            cache.flush_if_due();
        }
        if missed > 0 {
            return Err(format!("有 {missed} 段没译好，点“重试”再试一次。"));
        }
        Ok(if check {
            "连接成功。"
        } else {
            "翻译完成"
        }
        .to_owned())
    }
}
fn screen_source<'a>(line: &'a Line, cfg: &Config, cache: &crate::cache::Memory) -> &'a str {
    if !line.translated.is_empty() || (line.text.ends_with("%)") && cache.get(&line.text).is_some())
    {
        &line.text
    } else {
        translate::screen_source(&line.text, cfg)
    }
}

struct Piece<'a> {
    original: &'a str,
    meaning: Option<translate::Meaning>,
}
impl<'a> Piece<'a> {
    fn local<'b>(
        original: &'a str,
        neighbors: impl Iterator<Item = &'b str>,
        cfg: &Config,
    ) -> Self {
        let meaning = if cfg.local() && cfg.lang <= 1 && cfg.glossary.trim().is_empty() {
            translate::nearby_meaning(original, neighbors)
        } else {
            None
        };
        Self { original, meaning }
    }
    // A contextual label never enters the global cache. A more specific
    // request uses its own text as the key, leaving the original untouched.
    fn key(&self) -> &str {
        match &self.meaning {
            Some(translate::Meaning::Specific(s)) => s,
            _ => self.original,
        }
    }
    fn fixed(&self) -> Option<&str> {
        match &self.meaning {
            Some(translate::Meaning::Label(s)) => Some(s),
            _ if self.original.trim().is_empty() => Some(self.original),
            _ => None,
        }
    }
    fn lookup<'b>(&'b self, cache: &'b crate::cache::Memory) -> Option<&'b str> {
        self.fixed()
            .or_else(|| cache.get(self.key()).map(String::as_str))
    }
}

fn screen_piece<'a>(
    context: &translate::PageContext,
    blocks: &'a [Line],
    i: usize,
    cfg: &Config,
    cache: &crate::cache::Memory,
) -> Piece<'a> {
    let current = &blocks[i];
    let original = screen_source(current, cfg, cache);
    if let Some(label) = context.fixed_line(i, cfg) {
        return Piece {
            original,
            meaning: Some(translate::Meaning::Label(label)),
        };
    }
    let (x, y, _, h) = current.rect;
    let neighbors = (i.saturating_sub(6)..(i + 7).min(blocks.len()))
        .filter(|&j| j != i)
        .filter_map(|j| {
            let row = &blocks[j];
            let (a, b, _, d) = row.rect;
            let unit = h.max(d).max(1);
            let same_list = (a - x).abs() <= unit * 3 && (b - y).abs() <= unit * 12;
            let same_row = (b - y).abs() <= unit / 2 && (a - x).abs() <= unit * 36;
            (same_list || same_row).then_some(row.text.as_str())
        });
    Piece::local(original, neighbors, cfg)
}

fn adjacent<'a>(items: impl Iterator<Item = &'a str>) -> impl Iterator<Item = &'a str> {
    let mut newline = false;
    items
        .take_while(move |s| {
            if *s == "\r\n" {
                if newline {
                    return false;
                }
                newline = true;
            } else if !s.trim().is_empty() {
                newline = false;
            }
            true
        })
        .filter(|s| !s.trim().is_empty())
        .take(6)
}
fn manual_pieces<'a>(parts: &[&'a str], cfg: &Config) -> Vec<Piece<'a>> {
    parts
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            if parts.len() == 1 || s.trim().is_empty() {
                return Piece {
                    original: s,
                    meaning: None,
                };
            }
            let before = adjacent(parts[..i].iter().copied().rev());
            let after = adjacent(parts[i + 1..].iter().copied());
            Piece::local(s, before.chain(after), cfg)
        })
        .collect()
}

fn translated_line(line: &Line, source: &str, value: &str) -> Option<Line> {
    if value.is_empty() || value.trim().eq_ignore_ascii_case(source.trim()) {
        return None;
    }
    let mut result = line.clone();
    result.translated.clear();
    result.translated.push_str(value);
    // Copy the original, verified percentage verbatim. No number is inferred.
    result.translated.push_str(line.text.strip_prefix(source)?);
    Some(result)
}

// Show verified results while the model or image reader is still starting.
fn preview(blocks: &[Line], cache: &crate::cache::Memory, cfg: &Config, emit: &impl Fn(Message)) {
    let mut rows = Vec::new();
    let context = translate::PageContext::new(blocks);
    for (i, line) in blocks.iter().enumerate() {
        let piece = screen_piece(&context, blocks, i, cfg, cache);
        let value = piece
            .lookup(cache)
            .map(str::to_owned)
            .or_else(|| translate::known(piece.key(), cfg));
        if let Some(row) = value.and_then(|v| translated_line(line, piece.original, &v)) {
            rows.push(row);
        }
    }
    if !rows.is_empty() {
        emit(Message::Lines(rows));
    }
}

// An edit superseding a large job must not wait for the backend if every
// line can already be answered locally. Keep work on the UI thread bounded,
// and leave unknown text, custom terminology and all remote work to run().
pub(crate) fn ready_manual(text: &str, cfg: &Config) -> Option<String> {
    if !cfg.local()
        || cfg.lang > 2
        || !cfg.glossary.is_empty()
        || text.len() > 256
        || text.trim().is_empty()
        || text.lines().count() > 8
    {
        return None;
    }
    let mut answer = String::with_capacity(text.len());
    for part in manual_pieces(&translation_parts(text, cfg), cfg) {
        if let Some(t) = part.fixed() {
            answer.push_str(t);
        } else {
            answer.push_str(&translate::known(part.key(), cfg)?);
        }
    }
    Some(answer)
}

// Long paragraphs can contain several unrelated numbers or negations.
// Validate each sentence independently, so one bad result cannot discard
// the entire paragraph. Leave short text and custom terminology intact.
fn translation_parts<'a>(text: &'a str, cfg: &Config) -> Vec<&'a str> {
    if !cfg.compact() || cfg.lang > 2 || !cfg.glossary.trim().is_empty() || text.len() < 144 {
        return typed_parts(text);
    }
    split_lines(text, Some(cfg.lang))
}

fn sentences<'a>(text: &'a str, lang: usize, out: &mut Vec<&'a str>) -> bool {
    if text.len() < 144
        || text.contains([
            '"', '“', '”', '「', '」', '『', '』', '(', ')', '（', '）', '{', '}',
        ])
        || translate::verbatim(text)
    {
        return false;
    }
    let jp = matches!(lang, 0 | 2) && text.chars().any(|c| matches!(c,'ぁ'..='ヿ'|'ｦ'..='ﾟ'));
    if (jp && text.chars().count() < 68)
        || (!jp && (lang == 2 || text.len() < 160 || !translate::has_latin_pair(text)))
    {
        return false;
    }
    let mut boundaries = Vec::new();
    let mut from = 0;
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        let tail = &text[end..];
        if jp {
            if !matches!(c, '。' | '！' | '？') || tail.starts_with(['。', '！', '？', '…'])
            {
                continue;
            }
        } else {
            if !matches!(c, '.' | '?' | '!')
                || !tail.starts_with(char::is_whitespace)
                || !tail
                    .trim_start()
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_uppercase)
            {
                continue;
            }
            if c == '.' {
                let last = text[from..i]
                    .split_whitespace()
                    .next_back()
                    .unwrap_or_default();
                if last.len() <= 1
                    || last.contains('.')
                    || matches!(
                        last.to_ascii_lowercase().as_str(),
                        "mr" | "mrs"
                            | "ms"
                            | "dr"
                            | "st"
                            | "jr"
                            | "sr"
                            | "prof"
                            | "rev"
                            | "co"
                            | "inc"
                            | "ltd"
                            | "no"
                            | "vs"
                            | "etc"
                            | "fig"
                            | "dept"
                            | "mt"
                            | "ave"
                    )
                {
                    continue;
                }
            }
        }
        if end - from < 12 || tail.trim_start().len() < 12 {
            continue;
        }
        let next = text.len() - tail.trim_start().len();
        boundaries.push((end, next));
        from = next;
    }
    // Keep adjacent pairs together. A run of complete sentences offers
    // enough parallel work to justify splitting the paragraph.
    if boundaries.len() < 2 {
        return false;
    }
    let mut from = 0;
    for (end, next) in boundaries {
        append_chunks(&text[from..end], out);
        if next > end {
            out.push(&text[end..next]);
        }
        from = next;
    }
    append_chunks(&text[from..], out);
    true
}

// Keep the original separators. Splitting a long line for the model must not
// insert a line break into the result or discard indentation and empty lines.
fn typed_parts(text: &str) -> Vec<&str> {
    split_lines(text, None)
}

fn split_lines(text: &str, lang: Option<usize>) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut remaining = text;
    while !remaining.is_empty() {
        let i = remaining.find(['\r', '\n']).unwrap_or(remaining.len());
        let line = &remaining[..i];
        remaining = &remaining[i..];
        if !lang.is_some_and(|lang| sentences(line, lang, &mut parts)) {
            append_chunks(line, &mut parts);
        }
        if !remaining.is_empty() {
            parts.push("\r\n");
            remaining = remaining
                .strip_prefix("\r\n")
                .unwrap_or_else(|| &remaining[1..]);
        }
    }
    parts
}

fn append_chunks<'a>(mut rest: &'a str, parts: &mut Vec<&'a str>) {
    while !rest.is_empty() {
        let body = rest.trim_start();
        if body.len() != rest.len() {
            parts.push(&rest[..rest.len() - body.len()]);
            rest = body;
            continue;
        }
        let part = typed_chunk(rest).trim_end();
        parts.push(part);
        rest = &rest[part.len()..];
    }
}

fn typed_chunk(text: &str) -> &str {
    const LIMIT: usize = 360;
    let Some((end, next)) = text.char_indices().nth(LIMIT) else {
        return text;
    };
    let prefix = &text[..end];
    if !next.is_whitespace() {
        for (i, ch) in prefix.char_indices().rev().take(LIMIT / 2) {
            let closing_quote = matches!(next, '”' | '’' | '"' | '\'' | '»' | '」' | '』');
            if ch.is_whitespace()
                || (!closing_quote && matches!(ch, '。' | '！' | '？' | '!' | '?'))
            {
                return &prefix[..i + ch.len_utf8()];
            }
        }
    }
    // A hard cut can land inside a decimal even in prose without spaces.
    if next.is_ascii_digit() || matches!(next, '.' | ',') {
        let before = prefix.trim_end_matches(|c: char| {
            c.is_ascii_digit() || matches!(c, '.' | ',' | '+' | '-' | '−')
        });
        if !before.is_empty() {
            return before;
        }
    }
    prefix
}

// Keep the heading first. Give it and one short, nearby line a head start
// before a large prompt batch can occupy the GPU. Publishing uses source
// keys, so the display order, positions and duplicates remain unchanged.
fn prioritize_first_result(pending: &mut [String], slots: usize, needed: bool) -> bool {
    if !needed || slots < 8 || pending.len() < 12 {
        return false;
    }
    let shortest = (1..8).min_by_key(|&i| pending[i].chars().count()).unwrap();
    pending.swap(1, shortest);
    true
}
// Translate main headings and upper-viewport body text before peripheral or
// lower-edge labels without altering display order.
fn prioritize_pending(blocks: &[Line], pending: &mut Vec<String>) {
    if pending.len() <= 1 || blocks.is_empty() {
        return;
    }
    let min_y = blocks.iter().map(|b| b.rect.1).min().unwrap_or(0);
    let max_y = blocks
        .iter()
        .map(|b| b.rect.1 + b.rect.3)
        .max()
        .unwrap_or(1);
    let fold = min_y + ((max_y - min_y).max(1) * 7) / 10;
    let mut heights: Vec<i32> = blocks.iter().map(|b| b.height).collect();
    heights.sort_unstable();
    let median_h = heights[heights.len() / 2];
    let mut first_pos: HashMap<&str, (u8, i32, i32)> = HashMap::new();
    for b in blocks {
        let len = b.text.chars().count();
        let tier = if b.rect.1 <= fold && (b.height >= median_h || (12..=220).contains(&len)) {
            0
        } else if b.rect.1 <= fold {
            1
        } else {
            2
        };
        first_pos
            .entry(b.text.as_str())
            .or_insert((tier, b.rect.1, b.rect.0));
    }
    pending.sort_by_key(|s| first_pos.get(s.as_str()).copied().unwrap_or((3, 0, 0)));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_context_stops_at_paragraphs_and_cannot_pollute_the_cache() {
        let mut cfg = Config::default();
        let text = "Git\nCheckout\n\nYour cart\nCheckout\n \nCheckout";
        let plan = manual_pieces(&typed_parts(text), &cfg);
        let mut cache = crate::cache::Memory::default();
        cache.insert("Checkout".to_owned(), "缓存".to_owned());
        let results: Vec<_> = plan
            .iter()
            .filter(|p| p.original == "Checkout")
            .map(|p| p.lookup(&cache))
            .collect();
        assert_eq!(results, [Some("检出"), Some("结账"), Some("缓存")]);
        cfg.glossary = "checkout=办理退房".into();
        assert!(manual_pieces(&typed_parts(text), &cfg)
            .iter()
            .all(|p| p.meaning.is_none()));
        cfg.glossary.clear();
        cfg.mode = crate::config::Profile::Chat;
        assert!(manual_pieces(&typed_parts(text), &cfg)
            .iter()
            .all(|p| p.meaning.is_none()));
    }
    #[test]
    fn screen_context_does_not_cross_columns_or_overwrite_original_text() {
        let cfg = Config::default();
        let line = |s: &str, x, y| Line {
            text: s.into(),
            height: 16,
            rect: (x, y, 140, 16),
            translated: String::new(),
            color: 0,
            cell: None,
        };
        let lines = vec![
            line("Train timetable", 10, 8),
            line("Platform", 10, 36),
            line("Platform", 350, 66),
            line("The waiting room is closed.", 10, 84),
        ];
        let cache = crate::cache::Memory::default();
        let page = translate::PageContext::new(&lines);
        let piece = |i| screen_piece(&page, &lines, i, &cfg, &cache);
        assert_eq!(piece(1).fixed(), Some("站台"));
        assert!(piece(2).fixed().is_none());
        assert_eq!(piece(3).original, "The waiting room is closed.");
        assert_eq!(piece(3).key(), "The station waiting room is closed.");
        assert_eq!(
            translated_line(&lines[3], piece(3).original, "候车室已关闭。")
                .unwrap()
                .text,
            lines[3].text
        );
    }
    #[test]
    fn immediate_manual_answers_are_complete_local_and_keep_spacing() {
        let mut cfg = Config::default();
        let s = "  10 files remaining\n\n\tPause download  ";
        assert_eq!(
            ready_manual(s, &cfg).as_deref(),
            Some("  还剩 10 个文件\r\n\r\n\t暂停下载  ")
        );
        assert_eq!(ready_manual("ログイン", &cfg).as_deref(), Some("登录"));
        for text in [
            "\n\t  ",
            "Open\nThe window looks out over the harbour.",
            "The bus has left.",
        ] {
            assert_eq!(ready_manual(text, &cfg), None);
        }
        assert_eq!(ready_manual(&"Open\n".repeat(9), &cfg), None);
        assert_eq!(ready_manual(&"a".repeat(257), &cfg), None);
        cfg.glossary = "open=营业".into();
        assert_eq!(ready_manual("Open", &cfg), None);
        cfg.glossary.clear();
        cfg.mode = crate::config::Profile::Chat;
        assert_eq!(ready_manual(s, &cfg), None);
    }
    #[test]
    fn cached_or_fixed_text_does_not_require_a_successful_model_start() {
        let mut p = test_pipeline();
        let cfg = Config::default();
        let gen = Arc::new(AtomicU64::new(1));
        let run = |p: &mut Pipeline, text: &str| {
            p.run(
                Task {
                    id: 1,
                    config: cfg.clone(),
                    work: Work::Typed(text.into()),
                },
                &gen,
                &Mutex::new(()),
                &|_| {},
            )
        };
        let (send, ready) = mpsc::channel();
        send.send(Err("模拟启动错误".into())).unwrap();
        p.loading = Some(ModelLoad {
            model: cfg.model_name().into(),
            stop: Default::default(),
            thread: None,
            ready,
        });
        assert_eq!(run(&mut p, "3 of 10 items selected").unwrap(), "翻译完成");
        p.cache.insert(
            "There is a card on the desk.".into(),
            "桌子上有张卡片。".into(),
        );
        assert!(run(&mut p, "There is a card on the desk.").is_ok());
        assert!(p.loading.is_some());
        assert_eq!(
            run(&mut p, "There is an envelope on the desk.").unwrap_err(),
            "模拟启动错误"
        );
        assert!(p.loading.is_none());
    }
    #[test]
    fn cancelled_frame_keeps_startup_available_but_drop_stops_it() {
        let stop = Arc::new(AtomicU64::new(0));
        let (_tx, ready) = mpsc::channel();
        let load = ModelLoad {
            model: String::new(),
            stop: stop.clone(),
            thread: None,
            ready,
        };
        assert!(load.wait(&AtomicU64::new(2), 1).unwrap().is_none());
        assert_eq!(stop.load(Ordering::Acquire), 0);
        drop(load);
        assert_eq!(stop.load(Ordering::Acquire), 1);
    }
    #[test]
    fn blank_frame_clears_results_without_ocr_or_model_files() {
        let mut pipeline = test_pipeline();
        let frame = Frame {
            area: (0, 0, 96, 48),
            data: vec![170; 96 * 48 * 4],
        };
        let cleared = std::cell::Cell::new(false);
        let result = pipeline.run(
            Task {
                id: 1,
                config: Config::default(),
                work: Work::Screen(Arc::new(frame)),
            },
            &Arc::new(AtomicU64::new(1)),
            &Mutex::new(()),
            &|m| {
                if let Message::Lines(lines) = m {
                    assert!(lines.is_empty());
                    cleared.set(true);
                }
            },
        );
        assert!(result.is_ok() && cleared.get());
        assert!(pipeline.ocr.is_none() && pipeline.engine.is_none());
    }
    #[test]
    fn notify_after_enqueue_including_cached_replies_and_errors() {
        let worker = Worker::start(PathBuf::new());
        let (tx, wake) = mpsc::channel();
        worker.on_output(move || tx.send(()).unwrap());
        for text in ["Save", "Save", ""] {
            let id = worker.interrupt();
            worker
                .submit(Task {
                    id,
                    config: Config::default(),
                    work: Work::Typed(text.into()),
                })
                .unwrap();
            let mut got = String::new();
            loop {
                wake.recv_timeout(std::time::Duration::from_secs(3))
                    .unwrap();
                let (reply, msg) = worker.rx.try_recv().unwrap();
                assert_eq!(reply, id);
                match msg {
                    Message::Text(s) => got = s,
                    Message::Done(result) => {
                        assert_eq!(result.is_err(), text.is_empty());
                        break;
                    }
                    _ => {}
                }
            }
            assert_eq!(got, if text.is_empty() { "" } else { "保存" });
        }
    }
    #[test]
    fn changing_progress_only_reuses_the_exact_action_and_destination() {
        let mut cfg = Config::default();
        let mut cache = crate::cache::Memory::default();
        cache.insert(
            "Moving files to the folder".into(),
            "正在将文件移到文件夹".into(),
        );
        let row = |text: &str| Line {
            rect: (0, 0, 260, 18),
            height: 18,
            cell: None,
            color: 0,
            text: text.into(),
            translated: String::new(),
        };
        let rows = [
            row("Moving files to the folder (9%)"),
            row("Moving files to the folder (100%)"),
            row("Moving files to the drive (9%)"),
            row("Copying files to the folder (9%)"),
            row("25 files remaining"),
            row("1 folder remaining"),
            row("2 files remaining in the queue"),
        ];
        let got = std::cell::RefCell::new(Vec::new());
        preview(&rows, &cache, &cfg, &|m| {
            if let Message::Lines(v) = m {
                got.replace(v.into_iter().map(|l| l.translated).collect());
            }
        });
        assert_eq!(
            *got.borrow(),
            [
                "正在将文件移到文件夹 (9%)",
                "正在将文件移到文件夹 (100%)",
                "还剩 25 个文件",
                "还剩 1 个文件夹"
            ]
        );
        for text in [
            "Battery level (63%)",
            "Moving files (101%)",
            "Moving files (3.4%)",
            "Moving files (09%)",
            "Moving files (9%) failed",
            "Moving 8 files (20%)",
            "Moving files (0%) (100%)",
            "Moving a.txt (8%)",
        ] {
            assert_eq!(translate::screen_source(text, &cfg), text);
        }
        let text = rows[0].text.as_str();
        cfg.mode = crate::config::Profile::Chat;
        assert_eq!(translate::screen_source(text, &cfg), text);
        cfg.mode = crate::config::Profile::Compact;
        cfg.lang = 2;
        assert_eq!(translate::screen_source(text, &cfg), text);
        cfg.lang = 0;
        cfg.glossary = "Moving files=迁移数据".into();
        assert_eq!(translate::screen_source(text, &cfg), text);
        assert!(translate::PageContext::new(&rows)
            .fixed_line(4, &cfg)
            .is_none());
        cfg.glossary.clear();
        cache.insert(text.into(), "完整译文 (9%)".into());
        assert_eq!(screen_source(&rows[0], &cfg, &cache), text);
    }
    #[test]
    fn shared_page_hints_are_reset_for_every_pass() {
        let cfg = Config::default();
        let row = |text: &str| Line {
            rect: (0, 0, 220, 18),
            height: 18,
            cell: None,
            color: 0,
            text: text.into(),
            translated: String::new(),
        };
        let rows = [
            "Playground",
            "Activity",
            "Space",
            "Python",
            ".github",
            "News",
        ]
        .map(row);
        let page = translate::PageContext::new(&rows);
        let ordinary = translate::PageContext::new(&rows[..3]);
        for i in [2, 0, 1, 1, 0] {
            assert_eq!(
                page.fixed_line(i, &cfg).as_deref(),
                Some(["在线编程", "动态", "太空"][i])
            );
            assert_eq!(ordinary.fixed_line(i, &cfg), None);
        }
    }
    #[test]
    fn preview_preserves_user_terms_and_cached_results() {
        let cfg = Config {
            glossary: "Home=起始页".into(),
            ..Config::default()
        };
        let mut cache = crate::cache::Memory::default();
        cache.insert("User preferences".into(), "用户偏好设置".into());
        let labels = [
            "Home",
            "User preferences",
            "An untranslated article heading",
        ]
        .map(|s| Line {
            rect: (0, 0, 200, 20),
            height: 20,
            cell: None,
            color: 0,
            text: s.to_owned(),
            translated: String::new(),
        });
        let got = std::cell::RefCell::new(Vec::new());
        preview(&labels, &cache, &cfg, &|msg| {
            if let Message::Lines(v) = msg {
                got.replace(v.into_iter().map(|l| l.translated).collect());
            }
        });
        assert_eq!(*got.borrow(), ["起始页", "用户偏好设置"]);
    }
    #[test]
    fn typed_translation_retains_indent_blank_lines_and_wrapped_text() {
        let worker = Worker::start(PathBuf::new());
        let long = "あ".repeat(360);
        let config = Config {
            glossary: format!("Save=保存\nOpen=打开\n{long}=长句"),
            ..Config::default()
        };
        worker
            .submit(Task {
                id: worker.interrupt(),
                config,
                work: Work::Typed(format!("\r\n  Save \n\t \r\n\t{long}Open\nSave\n\n")),
            })
            .unwrap();
        let mut output = String::new();
        loop {
            let (_, message) = worker
                .rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            match message {
                Message::Text(text) => output = text,
                Message::Done(result) => {
                    result.unwrap();
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(output, "\r\n  保存 \r\n\t \r\n\t长句打开\r\n保存\r\n\r\n");
    }

    #[test]
    fn independent_sentences_keep_separators_abbreviations_and_numbers() {
        let mut cfg = Config::default();
        let one = "Meet Dr. Brown at the station just before the eight o'clock train.";
        let two = "The tickets cost $12.50 each at the station and $10 online.";
        let three = "A sign next to the main exit shows the current platform.";
        let text = format!("  {one}  {two}\t{three}\r\n\r\n{three} ");
        let parts = translation_parts(&text, &cfg);
        assert_eq!(parts.concat(), text);
        assert_eq!(
            parts,
            ["  ", one, "  ", two, "\t", three, "\r\n", "\r\n", three, " "]
        );
        let text = format!("{one} {two} {three}");
        cfg.lang = 2;
        assert_eq!(translation_parts(&text, &cfg), [text.as_str()]);
        cfg.lang = 0;
        cfg.glossary = "station=车站".into();
        assert_eq!(translation_parts(&text, &cfg), [text.as_str()]);
        cfg.glossary.clear();
        cfg.mode = crate::config::Profile::Chat;
        assert_eq!(translation_parts(&text, &cfg), [text.as_str()]);
    }
    #[test]
    fn do_not_break_quotes_or_let_distant_sentences_split_words_at_the_limit() {
        let cfg = Config::default();
        let quoted="The screen says “Ready. Press Enter to continue.” The light must be green. The cover must be in place before you turn on the machine. Ask the operator for help if the screen is still blank.";
        assert_eq!(translation_parts(quoted, &cfg), [quoted]);
        let sentence = "Letters will be delivered to the apartment building on weekdays.";
        let text = [sentence; 12].join(" ");
        let parts = translation_parts(&text, &cfg);
        assert_eq!(parts.concat(), text);
        assert_eq!(parts.iter().filter(|&&x| x == sentence).count(), 12);
        let jp = "乗り換えには少なくとも15分必要です。";
        let text = jp.repeat(6);
        assert_eq!(translation_parts(&text, &cfg), [jp; 6]);
        let long = format!("{} {} {}", "a".repeat(768), sentence, sentence);
        let parts = translation_parts(&long, &cfg);
        assert_eq!(parts.concat(), long);
        assert!(parts.iter().all(|s| s.chars().count() <= 360));
    }
    #[test]
    fn typed_preserves_cr_crlf_and_right_quotes() {
        assert_eq!(
            typed_parts("Save\r\rOpen\r").concat(),
            "Save\r\n\r\nOpen\r\n"
        );
        assert_eq!(
            typed_parts("\rA\r\nB\nC\r\n").concat(),
            "\r\nA\r\nB\r\nC\r\n"
        );
        let s = format!("{}“Stop!”", "Wait. ".repeat(59));
        let parts = typed_parts(&s);
        assert_eq!(parts.concat(), s);
        assert_eq!(parts.last(), Some(&"“Stop!”"));
    }
    #[test]
    fn typed_chunks_keep_decimals_whole_at_the_limit() {
        for n in 354..=360 {
            let source = format!("{}-12.345 mm", "温".repeat(n));
            let parts = typed_parts(&source);
            assert!(parts.iter().any(|s| s.contains("-12.345")), "{parts:?}");
            assert!(parts.iter().all(|s| s.chars().count() <= 360));
            assert_eq!(parts.concat(), source);
        }
        let source = format!("{}\t  3.25 volts", "a".repeat(354));
        assert_eq!(typed_parts(&source), [&source[..354], "\t  ", "3.25 volts"]);
        let digits = "1".repeat(800);
        assert_eq!(typed_parts(&digits).concat(), digits);
    }

    #[test]
    fn standby_allows_reuse_but_exit_waits_for_worker_cleanup() {
        let worker = Worker::start(PathBuf::new());
        let epoch = worker.epoch.clone();
        worker.standby();
        let id = worker.interrupt();
        let mut config = Config::default();
        config.glossary = "Port=指定译法".into();
        worker
            .submit(Task {
                id,
                config,
                work: Work::Typed("Port".into()),
            })
            .unwrap();
        loop {
            let (reply_id, msg) = worker
                .rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            assert_eq!(reply_id, id);
            if let Message::Done(result) = msg {
                result.unwrap();
                break;
            }
        }
        drop(worker);
        assert_ne!(epoch.load(Ordering::Acquire), id);
        // Only this test may still hold the generation counter after shutdown.
        assert_eq!(Arc::strong_count(&epoch), 1);
    }

    #[test]
    fn quit_does_not_wait_for_a_stalled_translation_service() {
        use std::time::Duration;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let config = Config {
            mode: crate::config::Profile::Chat,
            url: format!("http://{}/v1", listener.local_addr().unwrap()),
            model: "test".into(),
            ..Config::default()
        };
        let worker = Worker::start(PathBuf::new());
        worker
            .submit(Task {
                id: worker.interrupt(),
                config,
                work: Work::Check,
            })
            .unwrap();
        let (connected, pending) = mpsc::channel();
        thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                let _ = connected.send(stream);
            }
        });
        let stream = pending.recv_timeout(Duration::from_secs(5)).unwrap();
        let (done, exited) = mpsc::channel();
        let shutdown = thread::spawn(move || {
            drop(worker);
            let _ = done.send(());
        });
        let result = exited.recv_timeout(Duration::from_secs(2));
        drop(stream);
        shutdown.join().unwrap();
        assert!(result.is_ok(), "shutdown waited for an HTTP response");
    }

    fn test_pipeline() -> Pipeline {
        Pipeline {
            closing: Arc::new(AtomicBool::new(false)),
            root: PathBuf::new(),
            ocr: None,
            engine: None,
            loading: None,
            settings: None,
            cache: Default::default(),
            browser: None,
        }
    }

    fn mock_response(
        before_reply: impl FnOnce() + Send + 'static,
    ) -> (Config, thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let config = Config {
            mode: crate::config::Profile::Chat,
            url: format!("http://{}/v1", listener.local_addr().unwrap()),
            model: "test".into(),
            ..Config::default()
        };
        let job = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&socket);
            let mut size = 0;
            for line in reader.by_ref().lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = n.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; size]).unwrap();
            before_reply();
            let response = serde_json::json!({"choices":[{"message":{
                "content": r#"[{"id":0,"text":"请打开设置窗口。"}]"#
            }}]})
            .to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
        });
        (config, job)
    }

    #[test]
    fn interrupted_batch_does_not_cache_late_reply() {
        let mut p = test_pipeline();
        let epoch = Arc::new(AtomicU64::new(1));
        let gen = epoch.clone();
        let (config, job) = mock_response(move || {
            gen.fetch_add(1, Ordering::AcqRel);
        });
        let text = "Please open the settings window for this workspace.";
        let task = Task {
            id: 1,
            config,
            work: Work::Typed(text.into()),
        };
        let result = p.run(task, &epoch, &Mutex::new(()), &|_| {}).unwrap();
        assert_eq!(result, "");
        job.join().unwrap();
        assert!(p.cache.get(text).is_none());
    }

    #[test]
    fn connection_check_uses_fresh_cache_and_preserves_translation_settings() {
        let mut p = test_pipeline();
        let (mut config, job) = mock_response(|| {});
        let text = "Please open the settings window.";
        config.glossary = format!("{text}=术语表译文");
        p.settings = Some(config.clone());
        p.cache.switch_bucket(crate::cache::bucket_id(&config));
        p.cache.insert(text.into(), "屏幕译文".into());
        p.cache.insert_ephemeral("Port".into(), "手动译文".into());
        let task = Task {
            id: 1,
            config: config.clone(),
            work: Work::Check,
        };
        let reply = std::cell::RefCell::new(String::new());
        let result = p
            .run(
                task,
                &Arc::new(AtomicU64::new(1)),
                &Mutex::new(()),
                &|msg| {
                    if let Message::Text(s) = msg {
                        reply.replace(s);
                    }
                },
            )
            .unwrap();
        assert_eq!(result, "连接成功。");
        assert_eq!(&*reply.borrow(), "请打开设置窗口。");
        job.join().unwrap();
        assert!(p.settings.as_ref() == Some(&config));
        assert_eq!(p.cache.get(text).unwrap(), "屏幕译文");
        assert_eq!(p.cache.get("Port").unwrap(), "手动译文");
        assert_eq!(p.cache.len(), 2);
    }

    #[test]
    fn same_word_different_labels() {
        let mut p = test_pipeline();
        let line = |text: &str, y| Line {
            rect: (10, y, 130, 18),
            height: 18,
            text: text.into(),
            cell: None,
            translated: String::new(),
            color: 0,
        };
        let rows = [
            line("Firewall", 10),
            line("Port", 40),
            line("Ship", 160),
            line("Port", 190),
        ];
        let mut cfg = Config::default();
        assert_eq!(translate::contextual(&rows, 1, &cfg), Some("端口"));
        assert_eq!(translate::contextual(&rows, 3, &cfg), Some("港口"));
        cfg.glossary = "Port=指定译法".into();
        assert!(translate::contextual(&rows, 3, &cfg).is_none());
        let result = std::cell::RefCell::new(String::new());
        let task = Task {
            id: 1,
            config: cfg,
            work: Work::Typed("Port\n\nPort".into()),
        };
        p.run(
            task,
            &Arc::new(AtomicU64::new(1)),
            &Mutex::new(()),
            &|msg| {
                if let Message::Text(s) = msg {
                    result.replace(s);
                }
            },
        )
        .unwrap();
        assert_eq!(&*result.borrow(), "指定译法\r\n\r\n指定译法");
    }
    #[test]
    fn first_result_keeps_the_heading_and_ignores_faraway_shortcuts() {
        let original: Vec<_> = [
            "Heading",
            "Another longer sentence",
            "Small",
            "Some more",
            "Heading 2",
            "More text",
            "Text here",
            "Lists here",
            "OK",
            "A",
            "B",
            "C",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let mut lines = original.clone();
        assert!(!prioritize_first_result(&mut lines, 4, true));
        assert!(!prioritize_first_result(&mut lines, 16, false));
        assert!(!prioritize_first_result(&mut lines[..7], 16, true));
        assert_eq!(lines, original);
        assert!(prioritize_first_result(&mut lines, 16, true));
        assert_eq!(&lines[..3], ["Heading", "Small", "Another longer sentence"]);
        assert_eq!(&lines[3..], &original[3..]);
    }
    #[test]
    fn prioritize_pending_prefers_upper_headings_and_body_without_dropping() {
        let line = |text: &str, y, h| Line {
            rect: (10, y, 200, h),
            height: h,
            text: text.into(),
            cell: None,
            translated: String::new(),
            color: 0,
        };
        let blocks = [
            line("ok", 10, 12),
            line("Footer notice text here", 900, 16),
            line("Main Article Heading", 120, 28),
            line("Short paragraph describing the release.", 200, 16),
        ];
        let mut pending: Vec<String> = blocks.iter().map(|b| b.text.clone()).collect();
        prioritize_pending(&blocks, &mut pending);
        assert_eq!(pending.len(), 4);
        assert_eq!(pending[0], "Main Article Heading");
        assert_eq!(pending[1], "Short paragraph describing the release.");
        assert_eq!(pending[2], "ok");
        assert_eq!(pending[3], "Footer notice text here");
    }
}
