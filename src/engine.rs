use crate::{config::Config, wide, Result};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use std::{
    collections::HashMap,
    ffi::c_void,
    io::Read,
    mem::{size_of_val, zeroed},
    net::TcpListener,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, ChildStderr, Command, ExitStatus, Stdio},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::sleep,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Networking::WinHttp::*,
    Security::Cryptography::*,
    System::{JobObjects::*, Threading::CREATE_NO_WINDOW},
};
struct Http(*mut c_void);
// WinHTTP session and connection handles are documented as thread-safe for
// concurrent WinHttpOpenRequest calls; Drop only runs once the last Arc exits.
unsafe impl Send for Http {}
unsafe impl Sync for Http {}
impl Http {
    fn checked(p: *mut c_void) -> Result<Self> {
        if p.is_null() {
            Err("无法连接翻译服务。".into())
        } else {
            Ok(Self(p))
        }
    }
}
impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}
struct HttpClient {
    conn: Http,
    _session: Http,
}
#[derive(Clone)]
pub struct Server {
    compact: Option<Arc<crate::compact::Local>>,
    closing: Option<Arc<AtomicBool>>,
    generation: Option<(Arc<AtomicU64>, u64)>,
    http: Arc<Mutex<Option<Arc<HttpClient>>>>,
    pub model: String,
    pub slots: usize,
    token: String,
    host: String,
    port: u16,
    path: String,
    tls: bool,
    direct: bool,
}
impl Server {
    pub fn remote(cfg: &Config) -> Result<Self> {
        static URL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(https?)://([a-zA-Z0-9.\-]+)(?::(\d+))?(/[a-zA-Z0-9_./~%\-]*)?$").unwrap()
        });
        let c = URL
            .captures(cfg.url.trim())
            .ok_or("请检查联网地址，例如 https://api.openai.com/v1")?;
        let tls = &c[1] == "https";
        let host = c[2].to_lowercase();
        let direct = matches!(host.as_str(), "127.0.0.1" | "localhost");
        if !tls && !direct {
            return Err("联网地址需要以 https:// 开头。".into());
        }
        if cfg.key.chars().any(char::is_control)
            || cfg.model.trim().is_empty()
            || cfg.model.chars().any(char::is_control)
        {
            return Err("请检查模型和密钥。".into());
        }
        let port = match c.get(3) {
            Some(n) => n.as_str().parse::<u16>().map_err(|_| "端口无效")?,
            None => {
                if tls {
                    443
                } else {
                    80
                }
            }
        };
        if port == 0 {
            return Err("端口无效".into());
        }
        let base = c
            .get(4)
            .map(|x| x.as_str())
            .unwrap_or("")
            .trim_end_matches('/');
        let base = base.strip_suffix("/chat/completions").unwrap_or(base);
        Ok(Self {
            compact: None,
            closing: None,
            generation: None,
            http: Arc::new(Mutex::new(None)),
            model: cfg.model.trim().into(),
            slots: DEFAULT_SLOTS,
            token: cfg.key.clone(),
            host,
            port,
            path: base.to_owned(),
            tls,
            direct,
        })
    }
    pub fn cancel_on_exit(&mut self, closing: Arc<AtomicBool>) {
        self.closing = Some(closing);
    }
    pub fn bind_local_job(&mut self, generation: Arc<AtomicU64>, id: u64) {
        self.generation = Some((generation, id));
    }
    fn superseded(&self) -> bool {
        self.generation
            .as_ref()
            .is_some_and(|(current, id)| current.load(Ordering::Acquire) != *id)
    }
    fn chat_request(&self, mut payload: Value) -> Result<Value> {
        // The bundled server can stop decoding when its client disconnects.
        // Use streaming to get cancellation points, never to show unverified
        // text. Custom models and external endpoints keep their protocol.
        if self.generation.is_some() {
            if self.superseded() {
                return Err("已停止".into());
            }
            payload["stream"] = Value::Bool(true);
        }
        let Some(closing) = &self.closing else {
            return self.request(Some(payload));
        };
        // Synchronous WinHTTP may still be waiting on a slow service at exit.
        // Only the request thread owns its HTTP handles. It never borrows OCR
        // or engine state, so shutdown can safely stop waiting for the reply.
        let stopped = || closing.load(Ordering::Acquire);
        if stopped() {
            return Err("已停止".into());
        }
        let server = self.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .spawn(move || {
                let _ = tx.send(server.request(Some(payload)));
            })
            .map_err(|_| "无法启动翻译请求")?;
        while !stopped() {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(reply) => return reply,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("翻译请求中断".into()),
            }
        }
        Err("已停止".into())
    }
    pub fn chat(&self, payload: Value) -> Result<String> {
        if let Some(model) = &self.compact {
            if self.superseded() {
                return Err("已停止".into());
            }
            let text = model.request(&payload, self.generation.clone(), self.closing.clone())?;
            return strip_think(&text);
        }
        let result = self.chat_request(payload)?;
        if result["choices"][0]["finish_reason"] == "length" {
            return Err("译文过长，请分段翻译。".into());
        }
        let content = result["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| "没有收到完整的翻译。".to_owned())?;
        strip_think(content)
    }
    fn client(&self) -> Result<Arc<HttpClient>> {
        if let Ok(guard) = self.http.lock() {
            if let Some(existing) = guard.as_ref() {
                return Ok(Arc::clone(existing));
            }
        }
        let created = unsafe {
            let session = Http::checked(WinHttpOpen(
                wide(concat!("QiyuanTranslate/", env!("CARGO_PKG_VERSION"))).as_ptr(),
                if self.direct {
                    WINHTTP_ACCESS_TYPE_NO_PROXY
                } else {
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
                },
                null(),
                null(),
                0,
            ))?;
            let conn = Http::checked(WinHttpConnect(
                session.0,
                wide(&self.host).as_ptr(),
                self.port,
                0,
            ))?;
            Arc::new(HttpClient {
                conn,
                _session: session,
            })
        };
        if let Ok(mut guard) = self.http.lock() {
            *guard = Some(Arc::clone(&created));
        }
        Ok(created)
    }
    fn reset_client(&self) {
        if let Ok(mut guard) = self.http.lock() {
            guard.take();
        }
    }
    fn request(&self, payload: Option<Value>) -> Result<Value> {
        unsafe {
            let health = payload.is_none();
            let streaming = !health && self.generation.is_some();
            let url = if health {
                "/health".to_string()
            } else {
                format!("{}/chat/completions", self.path)
            };
            let client = self.client()?;
            let timeout = if health { 500 } else { 20000 };
            let req = match Http::checked(WinHttpOpenRequest(
                client.conn.0,
                wide(if health { "GET" } else { "POST" }).as_ptr(),
                wide(&url).as_ptr(),
                null(),
                null(),
                null(),
                if self.tls { WINHTTP_FLAG_SECURE } else { 0 },
            )) {
                Ok(r) => r,
                Err(e) => {
                    self.reset_client();
                    return Err(e);
                }
            };
            WinHttpSetTimeouts(
                req.0,
                3500,
                if health { 300 } else { 6000 },
                timeout,
                timeout,
            );
            let no_redirect: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            if WinHttpSetOption(
                req.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&no_redirect as *const u32).cast(),
                4,
            ) == 0
            {
                return Err("无法设置连接选项".into());
            }
            let mut headers = String::from("Content-Type: application/json; charset=utf-8\r\n");
            if !self.token.is_empty() && !health {
                headers.push_str(&format!("Authorization: Bearer {}\r\n", self.token));
            }
            let body = payload.map(|v| v.to_string()).unwrap_or_default();
            if streaming && self.superseded() {
                return Err("已停止".into());
            }
            if WinHttpSendRequest(
                req.0,
                wide(&headers).as_ptr(),
                u32::MAX,
                if body.is_empty() {
                    null()
                } else {
                    body.as_ptr().cast()
                },
                body.len() as _,
                body.len() as _,
                0,
            ) == 0
                || WinHttpReceiveResponse(req.0, null_mut()) == 0
            {
                self.reset_client();
                return Err("连接失败，请重试或改用本机翻译。".into());
            }
            let mut code = 0u32;
            let mut n = 4;
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut code as *mut u32).cast(),
                &mut n,
                null_mut(),
            );
            if code != 200 {
                return Err(match code {
                    401 | 403 => "请检查联网密钥和权限。".into(),
                    429 => "联网额度不足或请求过多，请改用本机翻译。".into(),
                    _ => format!("翻译服务暂不可用（{code}）。"),
                });
            }
            let mut buf = [0u8; 8192];
            let mut data = Vec::new();
            loop {
                let mut read = 0;
                // Read only what is available. Waiting for 8 KiB at a time
                // can block a replacement task for an entire long sentence.
                // Only this thread drops the synchronous request handle.
                let mut size = buf.len() as u32;
                if streaming {
                    if self.superseded() {
                        return Err("已停止".into());
                    }
                    if WinHttpQueryDataAvailable(req.0, &mut size) == 0 {
                        self.reset_client();
                        return Err("本机翻译连接中断".into());
                    }
                    if size == 0 {
                        break;
                    }
                    size = size.min(buf.len() as u32);
                }
                if WinHttpReadData(req.0, buf.as_mut_ptr().cast(), size, &mut read) == 0 {
                    self.reset_client();
                    return Err("网络中断".into());
                }
                if read == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..read as usize]);
                if data.len() > 2_000_000 {
                    return Err("回复过长".into());
                }
            }
            if streaming {
                return stream_result(&data);
            }
            serde_json::from_slice(&data).map_err(|_| "无法读取翻译结果。".into())
        }
    }
}
// One JSON object per data line in the local chat server's event stream.
// Parse after reassembly so UTF-8 and JSON may cross any read boundary.
fn stream_result(data: &[u8]) -> Result<Value> {
    let bad = || "本机翻译结果不完整。".to_owned();
    let mut content = String::new();
    let mut reason = None;
    let mut done = false;
    for line in std::str::from_utf8(data)
        .map_err(|_| bad())?
        .lines()
        .map(str::trim)
    {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if done {
            return Err(bad());
        }
        let event = line.strip_prefix("data:").ok_or_else(bad)?.trim();
        if event == "[DONE]" {
            done = true;
            continue;
        }
        let json: Value = serde_json::from_str(event).map_err(|_| bad())?;
        let choice = &json["choices"][0];
        if reason.is_some()
            || !choice["delta"].is_object()
            || !json["error"].is_null()
            || choice.get("index").is_some_and(|i| i.as_u64() != Some(0))
        {
            return Err(bad());
        }
        let text = &choice["delta"]["content"];
        if !text.is_null() {
            content.push_str(text.as_str().ok_or_else(bad)?);
        }
        if !choice["finish_reason"].is_null() {
            reason = Some(match choice["finish_reason"].as_str() {
                Some("stop") => "stop",
                Some("length") => "length",
                _ => return Err(bad()),
            });
        }
    }
    if !done || content.is_empty() || reason.is_none() {
        return Err(bad());
    }
    // Use the same length check, cleanup, number and glossary checks as
    // unstreamed responses.
    Ok(serde_json::json!({"choices":[{"message":{"content":content},"finish_reason":reason}]}))
}
fn strip_think(content: &str) -> Result<String> {
    static CLOSED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<think\b[^>]*>.*?</think>").unwrap());
    static OPEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<think\b[^>]*>.*$").unwrap());
    let without = CLOSED.replace_all(content, "");
    let had_open = OPEN.is_match(&without);
    let cleaned = OPEN.replace_all(&without, "").trim().to_owned();
    if cleaned.is_empty() && had_open {
        return Err("模型未输出译文，请关闭思考模式或更换模型。".into());
    }
    Ok(cleaned)
}
const STDERR_TAIL_BYTES: usize = 4096;
fn spawn_stderr_tail(mut stderr: ChildStderr) -> Arc<Mutex<Vec<u8>>> {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&tail);
    let _ = std::thread::Builder::new().spawn(move || {
        let mut buf = [0u8; 1024];
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                break;
            }
            if let Ok(mut out) = shared.lock() {
                if n >= STDERR_TAIL_BYTES {
                    out.clear();
                    out.extend_from_slice(&buf[n - STDERR_TAIL_BYTES..n]);
                } else {
                    let drop_len = (out.len() + n).saturating_sub(STDERR_TAIL_BYTES);
                    if drop_len > 0 {
                        out.drain(..drop_len);
                    }
                    out.extend_from_slice(&buf[..n]);
                }
            }
        }
    });
    tail
}
fn diagnose_engine_error(stderr: &str, exited: Option<ExitStatus>) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("out of memory")
        || lower.contains("bad_alloc")
        || lower.contains("outofdevicememory")
        || lower.contains("failed to allocate")
    {
        return "本机翻译内存或显存不足。请关闭占用较大的程序后重试。".into();
    }
    if lower.contains("failed to load model")
        || lower.contains("invalid gguf")
        || lower.contains("unknown model architecture")
        || lower.contains("error loading model")
    {
        return "模型文件无法加载或与当前引擎不兼容。请核对模型文件并重试。".into();
    }
    if lower.contains("address already in use") || lower.contains("could not bind") {
        return "本机翻译端口被占用。请重试。".into();
    }
    if lower.contains("unknown argument") || lower.contains("error while handling argument") {
        return "本机翻译引擎参数不兼容。请保留完整程序目录。".into();
    }
    if lower.contains("vulkan") && (lower.contains("error") || lower.contains("failed")) {
        return "显卡加速初始化失败。请更新显卡驱动或稍后重试。".into();
    }
    let last_line = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.to_ascii_lowercase().contains("api-key"))
        .map(|l| l.chars().take(120).collect::<String>());
    match (exited.and_then(|s| s.code()), last_line) {
        (Some(code), Some(line)) => format!("本机翻译未能就绪（退出码 {code}）：{line}"),
        (Some(code), None) => format!("本机翻译未能就绪（退出码 {code}）。请退出后重试。"),
        (None, Some(line)) => format!("本机翻译未能就绪：{line}"),
        (None, None) => "本机翻译未能就绪。请退出后重试。".into(),
    }
}
// Keep each offline engine below the lifetime of its owning app. The
// compact worker also waits for its pipe handshake before opening Vulkan.
pub(crate) struct ServerProcess {
    child: Child,
    _job: OwnedHandle,
}
pub(crate) fn supervise(mut child: Child) -> Result<ServerProcess> {
    let job = unsafe {
        let j = CreateJobObjectW(null(), null());
        let mut l: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        l.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if j.is_null()
            || SetInformationJobObject(
                j,
                JobObjectExtendedLimitInformation,
                (&l as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&l) as u32,
            ) == 0
            || AssignProcessToJobObject(j, child.as_raw_handle()) == 0
        {
            if !j.is_null() {
                CloseHandle(j);
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err("无法管理本机翻译进程。".into());
        }
        OwnedHandle::from_raw_handle(j)
    };
    Ok(ServerProcess { child, _job: job })
}
impl ServerProcess {
    pub(crate) fn finish(&mut self) {
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // The caller has closed the input pipe. Let the worker release its
        // driver state normally, with a bound on stalled shutdown.
        unsafe {
            WaitForSingleObject(self.child.as_raw_handle(), 200);
        }
        self.reap();
    }
    fn reap(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}
impl Drop for ServerProcess {
    fn drop(&mut self) {
        self.reap();
    }
}
pub struct Engine {
    process: Option<ServerProcess>,
    pub server: Server,
}
pub fn valid_gguf(file: &str) -> bool {
    let lower = file.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".gguf") else {
        return false;
    };
    !stem.is_empty()
        && !file.starts_with(['.', '-', ' '])
        && file.len() <= 240
        && !file.contains(['/', '\\', ':', '"', '<', '>', '|', '?', '*', ','])
        && !file.chars().any(char::is_control)
}
fn recommended_threads(logical_cpus: usize) -> usize {
    match logical_cpus {
        0..=2 => logical_cpus.max(1),
        3..=4 => logical_cpus,
        5..=8 => logical_cpus - 1,
        9..=16 => (logical_cpus / 2).max(6),
        _ => (logical_cpus / 2).clamp(8, 12),
    }
}
// Use the backend's own device numbering. Prefer the discrete GPU with the
// most free VRAM (even when an integrated GPU occupies Vulkan0).
fn select_embedding_device(devices: &str) -> Option<String> {
    let mut best_nvidia: Option<(u32, String)> = None;
    let mut best_discrete: Option<(u32, String)> = None;
    for line in devices.lines() {
        let trimmed = line.trim();
        let Some((id, rest)) = trimmed.split_once(':') else {
            continue;
        };
        if !id.starts_with("Vulkan") || !id[6..].chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Some(free) = rest
            .rsplit_once(", ")
            .and_then(|(_, s)| s.strip_suffix(" MiB free)"))
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if free < 4096 {
            continue;
        }
        let name = rest.trim().to_ascii_lowercase();
        let integrated = name.contains("uhd")
            || name.contains("iris")
            || name.contains("radeon(tm) graphics")
            || name.contains("microsoft")
            || name.contains("llvmpipe")
            || name.contains("swiftshader");
        if name.contains("nvidia") {
            if best_nvidia.as_ref().is_none_or(|(f, _)| free > *f) {
                best_nvidia = Some((free, id.to_owned()));
            }
        } else if !integrated && (name.contains("radeon") || name.contains("arc")) {
            if best_discrete.as_ref().is_none_or(|(f, _)| free > *f) {
                best_discrete = Some((free, id.to_owned()));
            }
        }
    }
    best_nvidia.or(best_discrete).map(|(_, id)| id)
}
static GPU_CACHE: LazyLock<Mutex<HashMap<PathBuf, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
fn probe_output(cmd: &mut Command, gen: &AtomicU64, id: u64) -> Option<String> {
    if gen.load(Ordering::Relaxed) != id {
        return None;
    }
    let Ok(mut child) = cmd
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return None;
    };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) && gen.load(Ordering::Relaxed) == id {
        match child.try_wait() {
            Ok(Some(_)) => {
                let Ok(o) = child.wait_with_output() else {
                    return None;
                };
                if !o.status.success() {
                    return None;
                }
                return Some(String::from_utf8_lossy(&o.stdout).into_owned());
            }
            Ok(None) => sleep(Duration::from_millis(15)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}
fn probe_gpu(dir: &Path, gen: &AtomicU64, id: u64) -> Option<String> {
    if let Ok(cache) = GPU_CACHE.lock() {
        if let Some(hit) = cache.get(dir) {
            return Some(hit.clone());
        }
    }
    let devices = probe_output(
        Command::new(dir.join("llama-server.exe"))
            .current_dir(dir)
            .arg("--list-devices"),
        gen,
        id,
    )?;
    if let Ok(mut cache) = GPU_CACHE.lock() {
        cache.insert(dir.to_path_buf(), devices.clone());
    }
    Some(devices)
}
fn low_vram(report: &str, weight_bytes: u64) -> bool {
    // A single reading can be mapped unambiguously. Keep automatic placement
    // on mixed/multi-GPU systems or if the driver cannot supply this metric.
    let Ok(free_mib) = report.trim().parse::<u64>() else {
        return false;
    };
    free_mib < weight_bytes.div_ceil(1024 * 1024) + 512
}
fn single_nvidia(devices: &str, report: &str) -> bool {
    static SINGLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:available devices:\s+)?vulkan[0-9]+:[ \t]+nvidia\b[^\r\n]*$").unwrap()
    });
    // Missing driver data is OK for a retry, but multiple readings are ambiguous.
    report.trim().lines().count() <= 1 && SINGLE.is_match(devices.trim())
}
const DEFAULT_SLOTS: usize = 4;
const CONTEXT_PER_SLOT: usize = 1536;

fn driver_memory(gen: &AtomicU64, id: u64) -> Option<String> {
    let system = PathBuf::from(std::env::var_os("SystemRoot")?).join("System32");
    let smi = system.join("nvidia-smi.exe");
    if !system.is_absolute() || !smi.is_file() {
        return None;
    }
    probe_output(
        Command::new(smi)
            .current_dir(&system)
            .args(["--query-gpu=memory.free", "--format=csv,noheader,nounits"]),
        gen,
        id,
    )
}
fn nvidia_placement(devices: &str, weights: &Path, free: &str) -> Option<Placement<'static>> {
    let devices = devices.to_ascii_lowercase();
    if !devices.contains("nvidia") || devices.contains("radeon") || devices.contains("arc") {
        return None;
    }
    if low_vram(free, weights.metadata().ok()?.len()) {
        return Some(Placement::Cpu);
    }
    single_nvidia(&devices, free).then_some(Placement::AutoNvidia)
}

// Only bundled 1.8B models on a single identified NVIDIA device qualify.
// Ignore the cached Vulkan budget, which can include pageable memory.
fn batch_slots(free: &str, cpus: usize) -> usize {
    match (free.trim().parse::<u32>(), cpus) {
        (Ok(12288..), 24..) => 24,
        (Ok(10240..), 16..) => 16,
        (Ok(8192..), 8..) => 8,
        _ => DEFAULT_SLOTS,
    }
}
enum Placement<'a> {
    Default,
    AutoNvidia,
    Embeddings(&'a str, usize),
    Cpu,
}
fn retry_on_cpu(placement: Placement<'_>, exited: Option<ExitStatus>, stderr: &str) -> bool {
    static OOM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:VK_ERROR_OUT_OF_DEVICE_MEMORY|e?ErrorOutOfDeviceMemory|OutOfDeviceMemoryError)\b").unwrap()
    });
    matches!(placement, Placement::AutoNvidia)
        && exited.is_some_and(|status| !status.success())
        && OOM.is_match(stderr)
}
impl Engine {
    // Cache device enumeration only. Check the current memory budget later
    // when we actually load weights. This never starts an inference server.
    pub fn alive(&mut self) -> bool {
        match &mut self.process {
            Some(process) => matches!(process.child.try_wait(), Ok(None)),
            None => self
                .server
                .compact
                .as_ref()
                .is_some_and(|local| local.alive()),
        }
    }
    pub fn launch(root: &Path, gen: &AtomicU64, id: u64) -> Result<Self> {
        Self::launch_model(
            root,
            gen,
            id,
            Config::default().installed(root).model_name(),
        )
    }
    pub fn launch_model(root: &Path, gen: &AtomicU64, id: u64, model: &str) -> Result<Self> {
        let dir = root.join("models").join("hunyuan-engine");
        if model == crate::compact::NAME || model.eq_ignore_ascii_case(crate::compact::FILE) {
            if gen.load(Ordering::Acquire) != id {
                return Err("已停止".into());
            }
            let local = crate::compact::Local::load(dir, gen, id)?;
            return Ok(Self {
                process: None,
                server: Server {
                    compact: Some(local),
                    closing: None,
                    generation: None,
                    http: Arc::new(Mutex::new(None)),
                    model: model.to_owned(),
                    slots: crate::compact::MAX_BATCH,
                    token: String::new(),
                    host: String::new(),
                    port: 0,
                    path: String::new(),
                    tls: false,
                    direct: true,
                },
            });
        }
        let weights = match model {
            "Hy-MT2-1.8B" | "Hy-MT3-1.8B" => format!("{model}-Q4_K_M.gguf"),
            file if valid_gguf(file) => file.to_owned(),
            _ => return Err("请填写模型文件名，包含 .gguf 后缀。".into()),
        };
        if !dir.join(&weights).is_file() {
            return Err("缺少模型。请运行下载脚本，或在设置里选择其他模型。".into());
        }
        // The app already has a bounded translation cache. Retaining an
        // additional prompt history for independent screen lines wastes RAM.
        let bundled = matches!(model, "Hy-MT2-1.8B" | "Hy-MT3-1.8B");
        let mut placement = Placement::Default;
        if bundled && std::env::var_os("LLAMA_ARG_DEVICE").is_none() {
            // Device enumeration and querying the current driver budget are
            // independent. Do both off the UI thread and only at model load.
            let (devices, free) = std::thread::scope(|scope| {
                let query =
                    std::thread::Builder::new().spawn_scoped(scope, || driver_memory(gen, id));
                let devices = probe_gpu(&dir, gen, id);
                let free = match query {
                    Ok(job) => job.join().unwrap_or_default(),
                    Err(_) => driver_memory(gen, id),
                };
                (devices, free.unwrap_or_default())
            });
            if let Some(devices) = devices {
                placement = nvidia_placement(&devices, &dir.join(&weights), &free)
                    .unwrap_or(Placement::Default);
                if matches!(placement, Placement::Cpu) {
                    return Self::start_server(&dir, gen, id, model, &weights, Placement::Cpu);
                }
                if let Some(device) = select_embedding_device(&devices) {
                    if matches!(placement, Placement::AutoNvidia)
                        && [
                            "LLAMA_ARG_KV_UNIFIED",
                            "LLAMA_ARG_KV_UNIFIED_PER_SLOT",
                            "LLAMA_ARG_N_PARALLEL",
                        ]
                        .iter()
                        .all(|k| std::env::var_os(k).is_none())
                    {
                        let slots = batch_slots(
                            &free,
                            std::thread::available_parallelism().map_or(1, usize::from),
                        );
                        // Older bundled servers may lack unified KV support.
                        // Retry with the original arguments on any failure.
                        if slots > DEFAULT_SLOTS {
                            if let Ok(engine) = Self::start_server(
                                &dir,
                                gen,
                                id,
                                model,
                                &weights,
                                Placement::Embeddings(&device, slots),
                            ) {
                                return Ok(engine);
                            }
                        }
                    }
                    if let Ok(engine) = Self::start_server(
                        &dir,
                        gen,
                        id,
                        model,
                        &weights,
                        Placement::Embeddings(&device, DEFAULT_SLOTS),
                    ) {
                        return Ok(engine);
                    }
                }
            }
        }
        // Retain normal tensor placement for CPU, other GPUs and custom GGUFs.
        Self::start_server(&dir, gen, id, model, &weights, placement)
    }
    fn start_server(
        dir: &Path,
        gen: &AtomicU64,
        id: u64,
        model: &str,
        weights: &str,
        placement: Placement<'_>,
    ) -> Result<Self> {
        if gen.load(Ordering::Relaxed) != id {
            return Err("已停止".into());
        }
        let port = TcpListener::bind(("127.0.0.1", 0))
            .and_then(|s| s.local_addr())
            .map_err(|_| "无法启动本机服务。")?
            .port();
        let mut bytes = [0u8; 24];
        if unsafe {
            BCryptGenRandom(
                null_mut(),
                bytes.as_mut_ptr(),
                24,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        } != 0
        {
            return Err("本机服务初始化失败。".into());
        }
        let token = bytes.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let slots = match placement {
            Placement::Embeddings(_, capacity) => capacity,
            _ => DEFAULT_SLOTS,
        };
        let server = Server {
            compact: None,
            closing: None,
            generation: None,
            http: Arc::new(Mutex::new(None)),
            model: model.into(),
            slots,
            token,
            host: "127.0.0.1".into(),
            port,
            path: "/v1".into(),
            tls: false,
            direct: true,
        };
        let mut cmd = Command::new(dir.join("llama-server.exe"));
        if let Placement::Embeddings(device, _) = placement {
            // Avoid keeping a second, file-backed copy of all uploaded weights
            // resident on Windows. Leave context and precision unchanged.
            cmd.args([
                "--load-mode",
                "none",
                "--override-tensor",
                &format!("token_embd.weight={device}"),
            ]);
        } else if matches!(placement, Placement::Cpu) {
            cmd.args(["--device", "none"]);
        }
        if slots > DEFAULT_SLOTS {
            cmd.args([
                "--kv-unified",
                "--kv-unified-per-slot",
                &CONTEXT_PER_SLOT.to_string(),
            ]);
        }
        let threads = recommended_threads(
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4),
        )
        .to_string();
        let mut child = cmd
            .current_dir(dir)
            // The two-thread cap in main is for OCR. The CPU backend in
            // llama-server also uses OpenMP and inherits it unless overridden.
            .env("OMP_THREAD_LIMIT", &threads)
            .args([
                "--model",
                weights,
                "--alias",
                model,
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--api-key",
                &server.token,
                "--parallel",
                &slots.to_string(),
                "--ctx-size",
                &(slots * CONTEXT_PER_SLOT).to_string(),
                "--cache-ram",
                "0",
                "--batch-size",
                "512",
                "--ubatch-size",
                "256",
                "--n-gpu-layers",
                if matches!(placement, Placement::Cpu) {
                    "0"
                } else {
                    "99"
                },
                "--threads",
                &threads,
                "--no-ui",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| "未能启动本机翻译。请检查模型目录。")?;
        let stderr_tail = child.stderr.take().map(spawn_stderr_tail);
        let mut e = Self {
            process: Some(supervise(child)?),
            server,
        };
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(45) && e.alive() {
            if gen.load(Ordering::Relaxed) != id {
                return Err("已停止".into());
            }
            if let Ok(v) = e.server.request(None) {
                if v["status"] == "ok" {
                    return Ok(e);
                }
            }
            // Bundled models normally become ready within the first few
            // seconds. Back off for slow disks and large custom models.
            let delay = if start.elapsed() < Duration::from_secs(2) {
                20
            } else {
                120
            };
            sleep(Duration::from_millis(delay));
        }
        let exited = e
            .process
            .as_mut()
            .and_then(|p| p.child.try_wait().ok().flatten());
        if exited.is_some() {
            sleep(Duration::from_millis(30));
        }
        let detail = stderr_tail
            .and_then(|buf| {
                buf.lock()
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
            })
            .unwrap_or_default();
        if retry_on_cpu(placement, exited, &detail) {
            drop(e);
            return Self::start_server(dir, gen, id, model, weights, Placement::Cpu);
        }
        Err(diagnose_engine_error(&detail, exited))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_stream_needs_a_complete_finish_and_never_returns_partial_text() {
        let start=": ping\r\n\r\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"}}]}\n\n";
        let first = "data: {\"choices\":[{\"delta\":{\"content\":\"不要\"}}]}\n\n";
        let last="data: {\"choices\":[{\"delta\":{\"content\":\"关闭。\"},\"finish_reason\":\"stop\"}]}\r\n\r\n";
        let end = "data: [DONE]\r\n";
        let full = [start, first, last, end].concat();
        let parsed = stream_result(full.as_bytes()).unwrap();
        assert_eq!(parsed["choices"][0]["message"]["content"], "不要关闭。");
        assert_eq!(
            stream_result(full.replace("stop", "length").as_bytes()).unwrap()["choices"][0]
                ["finish_reason"],
            "length"
        );
        for malformed in [
            start.to_owned(),
            [start, first, end].concat(),
            [first, last].concat(),
            [first, end, last, end].concat(),
            [last, first, end].concat(),
            [first, "data: {\"error\":\"failed\"}\n", last, end].concat(),
            [first, "data: {\"choices\":[{}]}\n", last, end].concat(),
            full.replace("stop", "content_filter"),
            full.replace("\"index\":0", "\"index\":1"),
            full.replace("\"不要\"", "42"),
            full.replace("不要", "不要\n"),
        ] {
            assert!(
                stream_result(malformed.as_bytes()).is_err(),
                "{malformed:?}"
            );
        }
        assert!(stream_result(&[255, 254]).is_err());
    }
    #[test]
    fn old_requests_hold_their_original_generation() {
        let mut server = Server::remote(&Config {
            url: "http://127.0.0.1:1/v1".into(),
            model: "sample".into(),
            ..Config::default()
        })
        .unwrap();
        let epoch = Arc::new(AtomicU64::new(1));
        assert!(server.generation.is_none());
        server.bind_local_job(epoch.clone(), 1);
        let first = server.clone();
        epoch.store(2, Ordering::Release);
        server.bind_local_job(epoch, 2);
        assert!(!server.superseded());
        assert!(first.superseded());
        assert_eq!(first.chat(serde_json::json!({})).unwrap_err(), "已停止");
    }
    #[test]
    fn cpu_retry_requires_an_unambiguous_nvidia_device() {
        let gpu = "Available devices:\r\n  Vulkan0: NVIDIA RTX (8192 MiB, 7100 MiB free)\r\n";
        assert!(single_nvidia(gpu, ""));
        assert!(single_nvidia(gpu, "7100\r\n"));
        assert!(!single_nvidia(gpu, "7100\r\n8200"));
        for other in ["NVIDIA RTX", "Intel UHD", "AMD Radeon", "Intel Arc"] {
            assert!(!single_nvidia(&format!("{gpu}  Vulkan1: {other}"), ""));
        }
        assert!(!single_nvidia("Vulkan0: Intel UHD", ""));
        assert!(!single_nvidia("NVIDIA driver loaded", ""));
    }
    #[test]
    fn cpu_retry_requires_a_failed_exit_and_explicit_device_oom() {
        use std::os::windows::process::ExitStatusExt;
        let failed = Some(ExitStatus::from_raw(1));
        let oom = "vk::Device::allocateMemory: ErrorOutOfDeviceMemory";
        assert!(retry_on_cpu(Placement::AutoNvidia, failed, oom));
        assert!(retry_on_cpu(
            Placement::AutoNvidia,
            failed,
            "VK_ERROR_OUT_OF_DEVICE_MEMORY"
        ));
        for other in [
            Placement::Default,
            Placement::Embeddings("Vulkan0", DEFAULT_SLOTS),
            Placement::Cpu,
        ] {
            assert!(!retry_on_cpu(other, failed, oom));
        }
        assert!(!retry_on_cpu(Placement::AutoNvidia, None, oom));
        assert!(!retry_on_cpu(
            Placement::AutoNvidia,
            Some(ExitStatus::from_raw(0)),
            oom
        ));
        for error in [
            "",
            "Vulkan0: out of memory",
            "std::bad_alloc",
            "failed to allocate",
            "VK_ERROR_OUT_OF_HOST_MEMORY",
            "cannot open OutOfDeviceMemory.gguf",
            "invalid GGUF",
            "address already in use",
        ] {
            assert!(!retry_on_cpu(Placement::AutoNvidia, failed, error));
        }
    }
    #[test]
    fn driver_headroom_is_only_used_for_unambiguous_readings() {
        let bytes = 1200 * 1024 * 1024;
        assert!(low_vram(" 484\r\n", bytes));
        assert!(low_vram("1711", bytes));
        assert!(!low_vram("1712", bytes));
        assert!(low_vram("1712", bytes + 1));
        for report in ["", "N/A", "484\n12000", "0 MiB", "13000"] {
            assert!(!low_vram(report, bytes));
        }
    }
    #[test]
    fn extra_slots_require_driver_headroom_and_cpu_capacity() {
        for report in ["", "N/A", "12288\n14000", "16384 MiB", "8191", "-1"] {
            assert_eq!(batch_slots(report, 32), 4);
        }
        assert_eq!(batch_slots("8192", 7), 4);
        assert_eq!(batch_slots("8192", 8), 8);
        assert_eq!(batch_slots("13100", 12), 8);
        assert_eq!(batch_slots(" 10240\r\n", 16), 16);
        assert_eq!(batch_slots("12287", 32), 16);
        assert_eq!(batch_slots("12288", 24), 24);
        assert_eq!(batch_slots("32000", 64), 24);
        let remote = Config {
            url: "https://example.com/v1".into(),
            model: "remote".into(),
            ..Default::default()
        };
        assert_eq!(Server::remote(&remote).unwrap().slots, DEFAULT_SLOTS);
    }
    #[test]
    fn only_offload_on_supported_devices_with_headroom() {
        assert_eq!(
            select_embedding_device("Available devices:\r\n  Vulkan0: NVIDIA GeForce RTX 4080 (16264 MiB, 15282 MiB free)\r\n").as_deref(),
            Some("Vulkan0")
        );
        assert_eq!(
            select_embedding_device("  Vulkan0: Intel(R) UHD Graphics 770 (8192 MiB, 7900 MiB free)\n  Vulkan1: NVIDIA GeForce RTX 4060 Laptop GPU (8192 MiB, 7200 MiB free)\n").as_deref(),
            Some("Vulkan1")
        );
        assert_eq!(
            select_embedding_device(
                "  Vulkan0: AMD Radeon RX 7800 XT (16384 MiB, 15000 MiB free)\n"
            )
            .as_deref(),
            Some("Vulkan0")
        );
        for s in [
            "",
            "Vulkan0: NVIDIA test (8192 MiB, 4095 MiB free)",
            "Vulkan0: Intel(R) UHD Graphics (8192 MiB, 8100 MiB free)",
            "Vulkan0: AMD Radeon(TM) Graphics (8192 MiB, 8100 MiB free)",
            "Vulkan1: NVIDIA RTX (unknown)",
        ] {
            assert_eq!(select_embedding_device(s), None, "{s}");
        }
        assert_eq!(recommended_threads(4), 4);
        assert_eq!(recommended_threads(8), 7);
        assert_eq!(recommended_threads(16), 8);
        assert_eq!(recommended_threads(32), 12);
    }
    use crate::translate;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Read, Write};
    fn fixture(replies: Vec<(u16, String)>) -> (Config, std::thread::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let cfg = Config {
            mode: 1,
            url: format!("http://{}/v1", listener.local_addr().unwrap()),
            model: "fixture".into(),
            ..Config::default()
        };
        let job = std::thread::spawn(move || {
            let mut seen = vec![];
            for (code, reply) in replies {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&sock);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("POST /v1/chat/completions "));
                let mut n = 0;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        n = v.trim().parse().unwrap()
                    }
                }
                let mut body = vec![0; n];
                reader.read_exact(&mut body).unwrap();
                seen.push(serde_json::from_slice(&body).unwrap());
                let response = json!({"choices":[{"message":{"content":reply}}]}).to_string();
                write!(sock,"HTTP/1.1 {code} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
            }
            seen
        });
        (cfg, job)
    }
    #[test]
    fn preserve_order_retry_only_bad_row() {
        let (cfg, job) = fixture(vec![
            (
                200,
                r#"[{"id":1,"text":"已完成。"},{"id":0,"text":"Please open the page."}]"#.into(),
            ),
            (200, r#"[{"id":0,"text":"请打开页面。"}]"#.into()),
        ]);
        let s = Server::remote(&cfg).unwrap();
        let data = translate::batch(
            &s,
            &cfg,
            &["Please open the page.".into(), "All done.".into()],
        )
        .unwrap();
        assert_eq!(data["Please open the page."], "请打开页面。");
        assert_eq!(data["All done."], "已完成。");
        let req = job.join().unwrap();
        let retry: Value =
            serde_json::from_str(req[1]["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(retry.as_array().unwrap().len(), 1);
    }
    #[test]
    fn quota_error() {
        let (cfg, job) = fixture(vec![(429, "".into())]);
        let server = Server::remote(&cfg).unwrap();
        assert!(server.chat(json!({})).unwrap_err().contains("额度"));
        job.join().unwrap();
    }
    #[test]
    fn test_hy_server() {
        let (mut config, job) = fixture(vec![(200, "请打开网页。".into())]);
        config.mode = 2;
        let r = translate::batch(
            &Server::remote(&config).unwrap(),
            &config,
            &["Please open the page.".into()],
        )
        .unwrap();
        assert_eq!(r.len(), 1);
        job.join().unwrap();
    }
    #[test]
    fn custom_file_stays_in_engine_dir() {
        assert!(valid_gguf("自选翻译-v2.Q5_K.GGUF"));
        for s in [
            "",
            ".gguf",
            "..\\model.gguf",
            "/a.gguf",
            "-m.gguf",
            "file.exe",
            "C:fake.gguf",
            "a.gguf:stream.gguf",
        ] {
            assert!(!valid_gguf(s));
        }
    }
    #[test]
    fn full_chat_url_and_custom_model() {
        let (mut cfg, job) = fixture(vec![(200, "你好".into())]);
        cfg.url.push_str("/chat/completions/");
        cfg.model = "my-team/translator:8b".into();
        cfg.mode = 2;
        let server = Server::remote(&cfg).unwrap();
        assert!(server.direct && server.token.is_empty());
        translate::batch(&server, &cfg, &["Hello".into()]).unwrap();
        let requests = job.join().unwrap();
        assert_eq!(requests[0]["model"], cfg.model);
    }
    #[test]
    fn strip_think_removes_reasoning_and_keeps_answer() {
        assert_eq!(
            strip_think("<think>Check [id:0] first</think>\n[{\"id\":0,\"text\":\"你好\"}]")
                .unwrap(),
            "[{\"id\":0,\"text\":\"你好\"}]"
        );
        assert_eq!(
            strip_think("<THINK>a</THINK>中文<think>b</think>译文").unwrap(),
            "中文译文"
        );
        assert!(strip_think("<think>still thinking without end").is_err());
    }
    #[test]
    fn diagnose_engine_error_classifies_and_redacts() {
        assert!(diagnose_engine_error("CUDA/Vulkan out of memory", None).contains("显存不足"));
        assert!(diagnose_engine_error("failed to load model foo.gguf", None).contains("无法加载"));
        assert!(diagnose_engine_error("could not bind socket", None).contains("占用"));
        let msg = diagnose_engine_error("secret --api-key deadbeef\nlast failure detail", None);
        assert!(!msg.contains("deadbeef"));
        assert!(msg.contains("last failure detail"));
    }
    #[test]
    fn reuses_keep_alive_connection_across_requests() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let cfg = Config {
            mode: 2,
            url: format!("http://{}/v1", listener.local_addr().unwrap()),
            model: "keepalive-test".into(),
            ..Config::default()
        };
        let accepts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = Arc::clone(&accepts);
        let job = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            for reply in ["你好", "世界"] {
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut n = 0;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        n = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; n];
                reader.read_exact(&mut body).unwrap();
                let response = json!({"choices":[{"message":{"content":reply}}]}).to_string();
                write!(sock, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}", response.len(), response).unwrap();
                sock.flush().unwrap();
            }
        });
        let server = Server::remote(&cfg).unwrap();
        assert_eq!(server.chat(json!({})).unwrap(), "你好");
        assert_eq!(server.chat(json!({})).unwrap(), "世界");
        job.join().unwrap();
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn rejects_insecure_urls() {
        for u in [
            "http://example.com/v1",
            "http://127.0.0.1:0/v1",
            "https://host/path?foo=bar",
            "https://user@site.net/",
        ] {
            assert!(Server::remote(&Config {
                url: u.into(),
                model: "mock".into(),
                ..Config::default()
            })
            .is_err())
        }
    }
}
