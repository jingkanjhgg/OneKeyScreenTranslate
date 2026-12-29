//! Local worker owned by a Windows job. Vulkan driver pools can outlive
//! the last device. Terminating the idle worker releases those allocations
//! without evicting the editor or its cached translations.
use super::{group, infer, Generation, FILE};
use crate::Result;
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    sync::{Mutex, Weak},
    thread::{Builder, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const MAX_TEXT: usize = 128 * 1024;
const FLAG: &str = "--compact-engine";

fn write_packet(mut out: impl Write, id: u64, tag: u32, text: &str) -> io::Result<()> {
    if text.len() > MAX_TEXT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut buf = Vec::with_capacity(16 + text.len());
    buf.extend_from_slice(&id.to_le_bytes());
    buf.extend_from_slice(&tag.to_le_bytes());
    buf.extend_from_slice(&(text.len() as u32).to_le_bytes());
    buf.extend_from_slice(text.as_bytes());
    out.write_all(&buf)?;
    out.flush()
}
fn read_packet(input: &mut impl Read) -> io::Result<(u64, u32, String)> {
    let mut h = [0u8; 16];
    input.read_exact(&mut h)?;
    let id = u64::from_le_bytes(h[..8].try_into().unwrap());
    let tag = u32::from_le_bytes(h[8..12].try_into().unwrap());
    let n = u32::from_le_bytes(h[12..].try_into().unwrap()) as usize;
    if n > MAX_TEXT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; n];
    input.read_exact(&mut data)?;
    Ok((
        id,
        tag,
        String::from_utf8(data).map_err(|_| io::ErrorKind::InvalidData)?,
    ))
}

// Request id 0 is reserved for startup. On requests the tag is the
// generation limit, with 0 cancelling a still-pending id. On replies it
// distinguishes success from an error. Payloads are length-prefixed UTF-8.
pub(super) struct Reply(u64);
impl Reply {
    pub(super) fn send(&self, value: Result<String>) -> io::Result<()> {
        let (tag, text) = match value {
            Ok(s) => (0, s),
            Err(s) => (1, s),
        };
        write_packet(io::stdout().lock(), self.0, tag, &text)
    }
}
pub(super) struct Req {
    pub(super) prompt: String,
    pub(super) max: u32,
    pub(super) tx: Reply,
    stop: Arc<AtomicBool>,
}
impl Req {
    pub(super) fn done(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

pub fn engine_mode() -> bool {
    if !std::env::args_os().nth(1).is_some_and(|s| s == FLAG) {
        return false;
    }
    let Some(dir) = std::env::args_os().nth(2) else {
        return true;
    };
    let mut hello = [0u8; 4];
    if io::stdin().read_exact(&mut hello).is_err() || &hello != b"QYT1" {
        return true;
    }
    let (tx, rx) = mpsc::channel();
    let exit = Arc::new(AtomicBool::new(false));
    let closed = exit.clone();
    if Builder::new()
        .name("read".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            let mut active: HashMap<u64, Weak<AtomicBool>> = HashMap::new();
            while let Ok((id, max, prompt)) = read_packet(&mut input) {
                if max == 0 {
                    if let Some(stop) = active.remove(&id).and_then(|v| v.upgrade()) {
                        stop.store(true, Ordering::Release);
                    }
                    continue;
                }
                active.retain(|_, stop| stop.strong_count() != 0);
                if id == 0 || max > 1024 || active.len() >= 128 || active.contains_key(&id) {
                    break;
                }
                let stop = Arc::new(AtomicBool::new(false));
                active.insert(id, Arc::downgrade(&stop));
                if tx
                    .send(Some(Req {
                        prompt,
                        max,
                        tx: Reply(id),
                        stop,
                    }))
                    .is_err()
                {
                    break;
                }
            }
            closed.store(true, Ordering::Release);
            for stop in active.into_values().filter_map(|q| q.upgrade()) {
                stop.store(true, Ordering::Release);
            }
            let _ = tx.send(None);
        })
        .is_err()
    {
        return true;
    }
    match infer::Model::open(&PathBuf::from(dir), || exit.load(Ordering::Acquire)) {
        Err(e) => {
            let _ = Reply(0).send(Err(format!("无法加载轻量模型。{e}")));
        }
        Ok(mut model) => {
            if Reply(0).send(Ok(String::new())).is_ok() {
                group::worker(&mut model, rx);
            }
        }
    }
    true
}

type Responses = HashMap<u64, mpsc::Sender<Result<String>>>;
pub struct Local {
    process: crate::engine::ServerProcess,
    input: Option<Mutex<ChildStdin>>,
    responses: Arc<Mutex<Option<Responses>>>,
    serial: AtomicU64,
    reader: Option<JoinHandle<()>>,
}
impl Local {
    pub fn load(dir: PathBuf, gen: &AtomicU64, id: u64) -> Result<Arc<Self>> {
        if !dir.join(FILE).is_file() {
            return Err("缺少混元 2 轻量模型，请先运行 Download-Compact.cmd。".into());
        }
        let mut child = Command::new(std::env::current_exe().map_err(|_| "未找到程序")?)
            .arg(FLAG)
            .arg(&dir)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|_| "无法启动轻量翻译")?;
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let process = crate::engine::supervise(child)?;
        input.write_all(b"QYT1").map_err(|_| "轻量翻译初始化中断")?;
        let (ready, wait) = mpsc::channel();
        let responses = Arc::new(Mutex::new(Some(Responses::from([(0, ready)]))));
        let replies = responses.clone();
        let reader = Builder::new()
            .name("replies".into())
            .spawn(move || {
                while let Ok((id, status, text)) = read_packet(&mut output) {
                    let mut map = replies.lock().unwrap();
                    if let Some(tx) = map.as_mut().and_then(|m| m.remove(&id)) {
                        let _ = tx.send(if status == 0 { Ok(text) } else { Err(text) });
                    }
                }
                replies.lock().unwrap().take();
            })
            .map_err(|_| "无法接收翻译")?;
        let local = Self {
            process,
            input: Some(Mutex::new(input)),
            responses,
            reader: Some(reader),
            serial: AtomicU64::new(1),
        };
        let start = Instant::now();
        while gen.load(Ordering::Acquire) == id {
            match wait.recv_timeout(Duration::from_millis(20)) {
                Ok(status) => {
                    status?;
                    return Ok(Arc::new(local));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("轻量翻译初始化中断".into())
                }
                _ if start.elapsed().as_secs() >= 45 => return Err("轻量翻译初始化超时".into()),
                _ => {}
            }
        }
        Err("已停止".into())
    }
    pub fn alive(&self) -> bool {
        self.reader.as_ref().is_some_and(|r| !r.is_finished())
    }
    fn send(&self, id: u64, max: u32, s: &str) -> io::Result<()> {
        write_packet(
            &mut *self.input.as_ref().unwrap().lock().unwrap(),
            id,
            max,
            s,
        )
    }
    pub fn request(
        &self,
        p: &serde_json::Value,
        generation: Generation,
        stop: Option<Arc<AtomicBool>>,
    ) -> Result<String> {
        let prompt = p["messages"][0]["content"].as_str().ok_or("缺少文本")?;
        if prompt.len() > MAX_TEXT {
            return Err("这段文字过长，请分段翻译。".into());
        }
        let max = p["max_tokens"].as_u64().unwrap_or(256).clamp(1, 1024) as u32;
        let cancelled = || {
            generation
                .as_ref()
                .is_some_and(|(n, id)| n.load(Ordering::Acquire) != *id)
                || stop.as_ref().is_some_and(|s| s.load(Ordering::Acquire))
        };
        if cancelled() {
            return Err("已停止".into());
        }
        let id = self.serial.fetch_add(1, Ordering::Relaxed);
        let (tx, wait) = mpsc::channel();
        self.responses
            .lock()
            .unwrap()
            .as_mut()
            .ok_or("轻量翻译中断")?
            .insert(id, tx);
        if self.send(id, max, prompt).is_err() {
            if let Some(map) = self.responses.lock().unwrap().as_mut() {
                map.remove(&id);
            }
            return Err("轻量翻译中断".into());
        }
        let start = Instant::now();
        loop {
            match wait.recv_timeout(Duration::from_millis(12)) {
                Ok(res) => return res,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("轻量翻译中断".into()),
                _ if cancelled() || start.elapsed().as_secs() >= 60 => {
                    if let Some(map) = self.responses.lock().unwrap().as_mut() {
                        map.remove(&id);
                    }
                    let _ = self.send(id, 0, "");
                    return Err(if cancelled() {
                        "已停止"
                    } else {
                        "轻量翻译超时"
                    }
                    .into());
                }
                _ => {}
            }
        }
    }
}
impl Drop for Local {
    fn drop(&mut self) {
        self.input.take();
        self.process.finish();
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pipe_packets_preserve_ids_newlines_and_unicode() {
        let mut bytes = Vec::new();
        write_packet(&mut bytes, 17, 256, "Line 1\r\n日本語\n中文🌎").unwrap();
        write_packet(&mut bytes, 3, 0, "").unwrap();
        let mut data = &bytes[..];
        assert_eq!(
            read_packet(&mut data).unwrap(),
            (17, 256, "Line 1\r\n日本語\n中文🌎".into())
        );
        assert_eq!(read_packet(&mut data).unwrap(), (3, 0, String::new()));
        assert!(read_packet(&mut data).is_err());
    }
    #[test]
    fn pipe_rejects_truncation_invalid_utf8_and_large_records() {
        let mut bytes = vec![];
        write_packet(&mut bytes, 7, 64, "x").unwrap();
        assert!(read_packet(&mut &bytes[..16]).is_err());
        bytes[16] = 255;
        assert!(read_packet(&mut &bytes[..]).is_err());
        bytes[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            read_packet(&mut &bytes[..]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(write_packet(Vec::new(), 8, 0, &"x".repeat(MAX_TEXT + 1)).is_err());
    }
}
