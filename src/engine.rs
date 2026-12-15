use crate::{config::Config, wide, Result};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use std::{
    ffi::c_void,
    mem::{size_of_val, zeroed},
    net::TcpListener,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::{Child, Command, Stdio},
    ptr::{null, null_mut},
    sync::atomic::{AtomicU64, Ordering},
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
pub struct Server {
    pub model: String,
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
            model: cfg.model.trim().into(),
            token: cfg.key.clone(),
            host,
            port,
            path: base.to_owned(),
            tls,
            direct,
        })
    }
    pub fn chat(&self, payload: Value) -> Result<String> {
        let result = self.request(Some(payload))?;
        if result["choices"][0]["finish_reason"] == "length" {
            return Err("译文过长，请分段翻译。".into());
        }
        result["choices"][0]["message"]["content"]
            .as_str()
            .map(|x| x.trim().to_owned())
            .ok_or_else(|| "没有收到完整的翻译。".into())
    }
    fn request(&self, payload: Option<Value>) -> Result<Value> {
        unsafe {
            let health = payload.is_none();
            let url = if health {
                "/health".to_string()
            } else {
                format!("{}/chat/completions", self.path)
            };
            let session = Http::checked(WinHttpOpen(
                wide(concat!("OneKeyScreenTranslate/", env!("CARGO_PKG_VERSION"))).as_ptr(),
                if self.direct {
                    WINHTTP_ACCESS_TYPE_NO_PROXY
                } else {
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
                },
                null(),
                null(),
                0,
            ))?;
            let timeout = if health { 500 } else { 20000 };
            WinHttpSetTimeouts(
                session.0,
                3500,
                if health { 300 } else { 6000 },
                timeout,
                timeout,
            );
            let conn = Http::checked(WinHttpConnect(
                session.0,
                wide(&self.host).as_ptr(),
                self.port,
                0,
            ))?;
            let req = Http::checked(WinHttpOpenRequest(
                conn.0,
                wide(if health { "GET" } else { "POST" }).as_ptr(),
                wide(&url).as_ptr(),
                null(),
                null(),
                null(),
                if self.tls { WINHTTP_FLAG_SECURE } else { 0 },
            ))?;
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
                if WinHttpReadData(req.0, buf.as_mut_ptr().cast(), 8192, &mut read) == 0 {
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
            serde_json::from_slice(&data).map_err(|_| "无法读取翻译结果。".into())
        }
    }
}
pub struct Engine {
    child: Child,
    _job: OwnedHandle,
    pub server: Server,
}
impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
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
// Use the backend's own device numbering. Do not guess Vulkan0 from the
// desktop adapter: multi-GPU and remote sessions can have a different order.
fn can_place_embeddings(devices: &str) -> bool {
    devices.lines().any(|line| {
        let Some(gpu) = line.trim().strip_prefix("Vulkan0: NVIDIA ") else {
            return false;
        };
        gpu.rsplit_once(", ")
            .and_then(|(_, free)| free.strip_suffix(" MiB free)"))
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|free| free >= 4096)
    })
}
fn probe_gpu(dir: &Path, gen: &AtomicU64, id: u64) -> bool {
    let Ok(mut child) = Command::new(dir.join("llama-server.exe"))
        .current_dir(dir)
        .arg("--list-devices")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) && gen.load(Ordering::Relaxed) == id {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child.wait_with_output().is_ok_and(|o| {
                    o.status.success() && can_place_embeddings(&String::from_utf8_lossy(&o.stdout))
                })
            }
            Ok(None) => sleep(Duration::from_millis(15)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}
impl Engine {
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    pub fn launch(root: &Path, gen: &AtomicU64, id: u64) -> Result<Self> {
        Self::launch_model(root, gen, id, Config::default().model_name())
    }
    pub fn launch_model(root: &Path, gen: &AtomicU64, id: u64, model: &str) -> Result<Self> {
        let dir = root.join("models").join("hunyuan-engine");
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
        if bundled && probe_gpu(&dir, gen, id) {
            if let Ok(engine) = Self::start_server(&dir, gen, id, model, &weights, true) {
                return Ok(engine);
            }
        }
        // Retain normal tensor placement for CPU, other GPUs and custom GGUFs.
        Self::start_server(&dir, gen, id, model, &weights, false)
    }
    fn start_server(
        dir: &Path,
        gen: &AtomicU64,
        id: u64,
        model: &str,
        weights: &str,
        gpu: bool,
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
        let server = Server {
            model: model.into(),
            token,
            host: "127.0.0.1".into(),
            port,
            path: "/v1".into(),
            tls: false,
            direct: true,
        };
        let mut cmd = Command::new(dir.join("llama-server.exe"));
        if gpu {
            // Avoid keeping a second, file-backed copy of all uploaded weights
            // resident on Windows. Leave context and precision unchanged.
            cmd.args([
                "--load-mode",
                "none",
                "--override-tensor",
                "token_embd.weight=Vulkan0",
            ]);
        }
        let mut child = cmd
            .current_dir(dir)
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
                "4",
                "--ctx-size",
                "8192",
                "--cache-ram",
                "0",
                "--batch-size",
                "512",
                "--ubatch-size",
                "256",
                "--n-gpu-layers",
                "99",
                "--threads",
                "8",
                "--no-ui",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "未能启动本机翻译。请检查模型目录。")?;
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
        let mut e = Self {
            child,
            _job: job,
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
            sleep(Duration::from_millis(120));
        }
        Err("本机翻译未能就绪。请退出后重试。".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_offload_on_supported_devices_with_headroom() {
        assert!(can_place_embeddings("Available devices:\r\n  Vulkan0: NVIDIA GeForce RTX 4080 (16264 MiB, 15282 MiB free)\r\n"));
        for s in [
            "",
            "Vulkan0: NVIDIA test (8192 MiB, 4095 MiB free)",
            "Vulkan0: Intel Integrated (8192 MiB, 8100 MiB free)",
            "Vulkan1: NVIDIA RTX (8192 MiB, 8192 MiB free)",
            "Vulkan0: NVIDIA RTX (unknown)",
        ] {
            assert!(!can_place_embeddings(s));
        }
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
