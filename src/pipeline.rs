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
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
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
    Done(String),
    Status(&'static str),
}
pub struct Worker {
    tx: Sender<Option<Task>>,
    pub rx: Receiver<(u64, Message)>,
    pub epoch: Arc<AtomicU64>,
}
impl Worker {
    pub fn start(root: PathBuf) -> Self {
        let (tx, input) = mpsc::channel::<Option<Task>>();
        let (output, rx) = mpsc::channel();
        let epoch = Arc::new(AtomicU64::new(0));
        let gen = epoch.clone();
        thread::spawn(move || {
            let mut state = Pipeline {
                root,
                ocr: None,
                engine: None,
                settings: None,
                cache: Default::default(),
                browser: None,
            };
            while let Ok(next) = input.recv() {
                let Some(t) = next else {
                    // Release resources on their owning thread, in order with new work.
                    state.engine = None;
                    state.ocr = None;
                    state.browser = None;
                    continue;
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
                let result = state.run(t, &gen, &emit);
                emit(Message::Done(match result {
                    Ok(s) | Err(s) => s,
                }));
            }
        });
        Self { tx, rx, epoch }
    }
    pub fn submit(&self, task: Task) -> Result<()> {
        self.tx
            .send(Some(task))
            .map_err(|_| "翻译服务已退出。请重新打开软件。".into())
    }
    pub fn standby(&self) {
        let _ = self.tx.send(None);
    }
    pub fn interrupt(&self) -> u64 {
        self.epoch.fetch_add(1, Ordering::AcqRel) + 1
    }
}
struct Pipeline {
    root: PathBuf,
    ocr: Option<Reader>,
    engine: Option<Engine>,
    settings: Option<Config>,
    cache: crate::cache::Memory,
    browser: Option<crate::web::BrowserReader>,
}
impl Pipeline {
    fn run(&mut self, task: Task, gen: &AtomicU64, emit: &impl Fn(Message)) -> Result<String> {
        let mut settings = task.config;
        if matches!(task.work, Work::Check) {
            settings.glossary.clear();
        }
        let cfg = &settings;
        if !self
            .settings
            .as_ref()
            .is_some_and(|old| old.same_translation(cfg))
        {
            self.cache.clear();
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
        let check = matches!(task.work, Work::Check);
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
                reading_order(&mut blocks);
                for line in &blocks {
                    pieces.push(line.text.clone())
                }
                if blocks.is_empty() {
                    emit(Message::Lines(blocks));
                    return Ok("还没看到外文，请滚动网页或换一页。".into());
                }
            }
            Work::Check => pieces.push("Please open the settings window.".to_owned()),
            Work::Typed(s) => {
                if s.trim().is_empty() {
                    return Err("请先输入外文。".into());
                }
                if s.chars().count() > 16000 {
                    return Err("一次最多翻译 16000 字，请分几次翻译。".into());
                }
                for line in s.lines() {
                    let mut rest = line;
                    while rest.chars().count() > 360 {
                        let split = rest.char_indices().nth(360).unwrap().0;
                        let ix = rest[..split]
                            .rfind([' ', '.', '。', '！', '？'])
                            .filter(|&i| i > split / 2)
                            .map(|i| i + rest[i..].chars().next().unwrap().len_utf8())
                            .unwrap_or(split);
                        pieces.push(rest[..ix].trim().to_owned());
                        rest = &rest[ix..];
                    }
                    pieces.push(rest.trim().to_owned());
                }
            }
        }
        let mut pending = vec![];
        let mut seen = HashSet::new();
        // Context belongs to this occurrence, not to the global translation cache.
        let fixed: Vec<_> = (0..blocks.len())
            .map(|i| {
                translate::counted_action(&blocks, i, cfg)
                    .or_else(|| translate::contextual(&blocks, i, cfg).map(str::to_owned))
            })
            .collect();
        if check {
            self.cache.remove(&pieces[0]);
        }
        for (i, text) in pieces.iter().enumerate() {
            if fixed.get(i).is_some_and(Option::is_some) {
                continue;
            }
            if !seen.insert(text) || self.cache.touch(text) {
                continue;
            }
            if let Some(known) = translate::known(text, cfg).filter(|_| !check) {
                self.cache.insert(text.clone(), known);
            } else {
                pending.push(text.clone());
            }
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
                    pieces
                        .iter()
                        .map(|l| cache.get(l).unwrap_or(l).as_str())
                        .collect::<Vec<_>>()
                        .join("\r\n"),
                ))
            }
        };
        let count = pending.len();
        if !check {
            publish(&self.cache)
        }
        if count == 0 {
            return Ok("翻译完成".into());
        }
        let remote;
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
            &self.engine.as_ref().unwrap().server
        } else {
            remote = Server::remote(cfg)?;
            &remote
        };
        let mut missed = 0;
        let mut done = 0;
        emit(Message::Status("正在翻译…"));
        if cfg.local() && count > 1 {
            let mut last = None;
            let mut failure = None;
            translate::stream_local(
                server,
                cfg,
                &pending,
                || gen.load(Ordering::Acquire) != task.id,
                |text, value| {
                    done += 1;
                    match value {
                        Ok(answer) => {
                            self.cache.insert(text, answer);
                        }
                        Err(e) => {
                            failure = Some(e);
                            missed += 1;
                        }
                    }
                    let now = std::time::Instant::now();
                    if done == count
                        || last.is_none_or(|t| now.duration_since(t).as_millis() >= 110)
                    {
                        publish(&self.cache);
                        last = Some(now);
                    }
                },
            );
            if gen.load(Ordering::Acquire) != task.id {
                return Ok(String::new());
            }
            if missed == count {
                return Err(failure.unwrap_or_else(|| "本机翻译未返回结果。".into()));
            }
        } else {
            for batch in pending.chunks(if cfg.mode == 1 { 12 } else { 4 }) {
                if gen.load(Ordering::Acquire) != task.id {
                    return Ok(String::new());
                }
                let update = match translate::batch(server, cfg, batch) {
                    Ok(rows) => rows,
                    Err(e) if e.starts_with("部分文字") => HashMap::new(),
                    Err(e) => {
                        publish(&self.cache);
                        return Err(e);
                    }
                };
                missed += batch.len() - update.len();
                self.cache.extend(update);
                done += batch.len();
                if screen || done == count || done <= 12 || done % 12 == 0 {
                    publish(&self.cache)
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_word_different_labels() {
        let mut p = Pipeline {
            root: PathBuf::new(),
            ocr: None,
            engine: None,
            settings: None,
            cache: Default::default(),
            browser: None,
        };
        let line = |text: &str, y| Line {
            rect: (10, y, 130, 18),
            height: 18,
            text: text.into(),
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
        p.run(task, &AtomicU64::new(1), &|msg| {
            if let Message::Text(s) = msg {
                result.replace(s);
            }
        })
        .unwrap();
        assert_eq!(&*result.borrow(), "指定译法\r\n\r\n指定译法");
    }
}
