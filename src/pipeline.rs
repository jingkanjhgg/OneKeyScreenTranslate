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
                settings: None,
                cache: cache_dir
                    .map(crate::cache::Memory::with_disk)
                    .unwrap_or_default(),
                browser: None,
            };
            while let Ok(next) = input.recv() {
                let t = match next {
                    Command::Run(task) => task,
                    Command::Standby => {
                        state.cache.flush();
                        state.engine = None;
                        state.ocr = None;
                        state.browser = None;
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
                    if current() {
                        let _ = output.send((id, m));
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
    pub fn standby(&self) {
        let _ = self.tx.send(Command::Standby);
    }
    pub fn interrupt(&self) -> u64 {
        let _guard = self.cache_writes.lock().unwrap_or_else(|e| e.into_inner());
        self.epoch.fetch_add(1, Ordering::AcqRel) + 1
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

struct Pipeline {
    closing: Arc<AtomicBool>,
    root: PathBuf,
    ocr: Option<Reader>,
    engine: Option<Engine>,
    settings: Option<Config>,
    cache: crate::cache::Memory,
    browser: Option<crate::web::BrowserReader>,
}
impl Pipeline {
    fn run(
        &mut self,
        task: Task,
        gen: &AtomicU64,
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
                .as_ref()
                .is_some_and(|e| e.server.model != cfg.model_name())
        {
            self.engine = None
        }
        let mut blocks = Vec::new();
        let mut pieces = Vec::new();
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
                // Cold start: OCR and loading the local model are independent.
                let cold = cfg.local() && !self.engine.as_mut().is_some_and(|e| e.alive());
                let root = &self.root;
                blocks = thread::scope(|scope| -> Result<_> {
                    let warm = cold.then(|| {
                        scope.spawn(|| Engine::launch_model(root, gen, task.id, cfg.model_name()))
                    });
                    let page = target
                        .map(|hw| {
                            self.browser
                                .get_or_insert_with(crate::web::BrowserReader::new)
                                .scan(hw, &frame, cfg.lang)
                        })
                        .unwrap_or_default();
                    if gen.load(Ordering::Acquire) != task.id
                        || target.is_some() && crate::web::browser() != target
                    {
                        return Err("请切回网页。".into());
                    }
                    let lines = if page.direct {
                        if let Some(ocr) = &mut self.ocr {
                            ocr.forget_frame();
                        }
                        emit(Message::Status("已读取网页原文"));
                        page.lines
                    } else {
                        page.protect(&mut frame);
                        if self.ocr.as_ref().map(Reader::language) != Some(cfg.lang) {
                            self.ocr = Some(Reader::new(root, cfg.lang)?);
                        }
                        self.ocr.as_mut().unwrap().read_screen(frame)?
                    };
                    if let Some(handle) = warm {
                        self.engine = Some(handle.join().map_err(|_| "本机翻译启动中断")??);
                    }
                    Ok(lines)
                })?;
                if gen.load(Ordering::Acquire) != task.id {
                    return Ok(String::new());
                }
                reading_order(&mut blocks);
                for line in &blocks {
                    pieces.push(line.text.clone())
                }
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
                text_parts = typed_parts(s);
            }
        }
        pieces.extend(
            text_parts
                .iter()
                .copied()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned),
        );
        let mut pending = vec![];
        let mut seen = HashSet::new();
        // Context belongs to this occurrence, not to the global translation cache.
        let fixed: Vec<_> = (0..blocks.len())
            .map(|i| {
                let b = &blocks[i];
                if !b.translated.is_empty() {
                    return Some(
                        translate::glossary(&b.text, cfg).unwrap_or_else(|| b.translated.clone()),
                    );
                }
                translate::counted_action(&blocks, i, cfg)
                    .or_else(|| translate::contextual(&blocks, i, cfg).map(str::to_owned))
            })
            .collect();
        let mut probe = check.then(crate::cache::Memory::default);
        let cache = probe.as_mut().unwrap_or(&mut self.cache);
        for (i, text) in pieces.iter().enumerate() {
            if fixed.get(i).is_some_and(Option::is_some) {
                continue;
            }
            if !seen.insert(text) || cache.touch(text) {
                continue;
            }
            if let Some(known) = translate::known(text, cfg).filter(|_| !check) {
                cache.insert_ephemeral(text.clone(), known);
            } else {
                pending.push(text.clone());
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
                        .enumerate()
                        .filter_map(|(i, b)| {
                            let val = fixed[i]
                                .as_deref()
                                .or_else(|| cache.get(&b.text).map(String::as_str))?;
                            if val.is_empty() || val.trim().eq_ignore_ascii_case(b.text.trim()) {
                                return None;
                            }
                            let mut line = b.clone();
                            line.translated = val.to_owned();
                            Some(line)
                        })
                        .collect(),
                ));
            } else {
                emit(Message::Text(
                    text_parts
                        .iter()
                        .map(|&s| cache.get(s).map_or(s, String::as_str))
                        .collect(),
                ))
            }
        };
        let count = pending.len();
        if !check {
            publish(cache)
        }
        if count == 0 {
            return Ok("翻译完成".into());
        }
        let mut remote;
        let server = if cfg.local() {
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
            translate::stream_local(server, cfg, &pending, cancelled, |text, value| {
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
                if done == count || last.is_none_or(|t| now.duration_since(t).as_millis() >= 110) {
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
            for batch in pending.chunks(if cfg.mode == 1 { 12 } else { 4 }) {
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
// Keep the original separators. Splitting a long line for the model must not
// insert a line break into the result or discard indentation and empty lines.
fn typed_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut remaining = text;
    while !remaining.is_empty() {
        let i = remaining.find(['\r', '\n']).unwrap_or(remaining.len());
        let mut rest = &remaining[..i];
        remaining = &remaining[i..];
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
        if !remaining.is_empty() {
            parts.push("\r\n");
            remaining = remaining
                .strip_prefix("\r\n")
                .unwrap_or_else(|| &remaining[1..]);
        }
    }
    parts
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
            mode: 1,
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
            mode: 1,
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
            .run(task, &AtomicU64::new(1), &Mutex::new(()), &|msg| {
                if let Message::Text(s) = msg {
                    reply.replace(s);
                }
            })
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
        p.run(task, &AtomicU64::new(1), &Mutex::new(()), &|msg| {
            if let Message::Text(s) = msg {
                result.replace(s);
            }
        })
        .unwrap();
        assert_eq!(&*result.borrow(), "指定译法\r\n\r\n指定译法");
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
