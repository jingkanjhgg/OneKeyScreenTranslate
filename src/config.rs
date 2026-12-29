use crate::{wide, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    mem::zeroed,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*, System::Registry::*};
const OLD: &str = r"Software\OneKeyScreenTranslate\OneKeyScreenTranslate";
const V1: &str = r"Software\OneKeyScreenTranslate\Rust";
const KEY: &str = r"Software\OneKeyScreenTranslate\Rust2";
pub const LANG: [&str; 7] = ["auto", "en", "ja", "ko", "de", "fr", "es"];
pub const NAMES: [&str; 7] = [
    "自动识别",
    "英语",
    "日语",
    "韩语",
    "德语",
    "法语",
    "西班牙语",
];
pub const MODES: [&str; 6] = [
    "本机翻译（推荐，混元 2）",
    "自定义接口（通用对话模型）",
    "自定义接口（混元等翻译模型）",
    "本机翻译（备用，混元 3）",
    "本机翻译（自选 GGUF 翻译模型）",
    "本机轻量（混元 2，462 MB，试用）",
];
pub const ACTIONS: [&str; 5] = ["toggle", "region", "window", "hide", "read"];
pub const DEFAULT: [&str; 5] = [
    "Ctrl+Alt+T",
    "Ctrl+Alt+R",
    "Ctrl+Alt+W",
    "Ctrl+Alt+H",
    "Ctrl+Alt+L",
];
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub mode: usize,
    pub lang: usize,
    pub remote_view: bool,
    pub url: String,
    pub model: String,
    pub gguf: String,
    pub key: String,
    pub key_error: bool,
    pub glossary: String,
    pub keys: [String; 5],
}
impl Default for Config {
    fn default() -> Self {
        Self {
            mode: 0,
            lang: 0,
            remote_view: false,
            url: String::new(),
            model: String::new(),
            gguf: String::new(),
            key: String::new(),
            key_error: false,
            glossary: String::new(),
            keys: DEFAULT.map(str::to_string),
        }
    }
}
fn get(sub: &str, name: &str) -> Option<String> {
    unsafe {
        let mut size = 0;
        let path = wide(sub);
        let key = wide(name);
        if RegGetValueW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            key.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut size,
        ) != 0
            || size > 262144
        {
            return None;
        }
        let mut bytes = vec![0u16; size as usize / 2 + 1];
        if RegGetValueW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            key.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            bytes.as_mut_ptr().cast(),
            &mut size,
        ) != 0
        {
            return None;
        }
        Some(
            String::from_utf16_lossy(&bytes)
                .trim_end_matches('\0')
                .to_owned(),
        )
    }
}
fn put(name: &str, s: &str) -> Result<()> {
    unsafe {
        let buf = wide(s);
        if RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(KEY).as_ptr(),
            wide(name).as_ptr(),
            REG_SZ,
            buf.as_ptr().cast(),
            (buf.len() * 2) as u32,
        ) != 0
        {
            return Err("设置没能保存，请重试。".into());
        }
        Ok(())
    }
}
fn protect(s: &str, decode: bool) -> Result<String> {
    unsafe {
        if s.is_empty() {
            return Ok(String::new());
        }
        let mut b = if decode {
            STANDARD.decode(s).map_err(|_| "请重新填写联网密钥")?
        } else {
            s.as_bytes().to_vec()
        };
        let data = CRYPT_INTEGER_BLOB {
            cbData: b.len() as u32,
            pbData: b.as_mut_ptr(),
        };
        let mut result = zeroed();
        let ok = if decode {
            CryptUnprotectData(&data, null_mut(), null(), null(), null(), 1, &mut result)
        } else {
            CryptProtectData(&data, null(), null(), null(), null(), 1, &mut result)
        };
        if ok == 0 {
            return Err("Windows 无法处理该密钥，请重新设置。".into());
        }
        let out = std::slice::from_raw_parts(result.pbData, result.cbData as usize);
        let text = if decode {
            String::from_utf8_lossy(out).into_owned()
        } else {
            STANDARD.encode(out)
        };
        LocalFree(result.pbData.cast());
        Ok(text)
    }
}
impl Config {
    pub fn same_translation(&self, other: &Self) -> bool {
        self.mode == other.mode
            && self.lang == other.lang
            && self.model == other.model
            && self.gguf == other.gguf
            && self.url == other.url
            && self.glossary == other.glossary
            && self.key == other.key
    }
    pub fn local(&self) -> bool {
        matches!(self.mode, 0 | 3 | 4 | 5)
    }
    pub fn bundled(&self) -> bool {
        matches!(self.mode, 0 | 3 | 5)
    }
    pub fn compact(&self) -> bool {
        self.mode == 5
    }
    pub fn installed(mut self, root: &std::path::Path) -> Self {
        if self.mode == 0 {
            let dir = root.join("models").join("hunyuan-engine");
            if !dir.join("Hy-MT2-1.8B-Q4_K_M.gguf").is_file()
                && dir.join(crate::compact::FILE).is_file()
            {
                self.mode = 5;
            }
        }
        self
    }
    pub fn model_name(&self) -> &str {
        if self.mode == 4 {
            &self.gguf
        } else if self.mode == 5 {
            crate::compact::NAME
        } else if self.mode == 3 {
            "Hy-MT3-1.8B"
        } else {
            "Hy-MT2-1.8B"
        }
    }
    pub fn load() -> Self {
        let read = |name: &str| {
            get(KEY, name)
                .or_else(|| get(V1, name))
                .or_else(|| get(OLD, name))
                .unwrap_or_default()
        };
        let mut c = Self::default();
        c.remote_view = get(KEY, "remote_view").as_deref() == Some("1");
        // A first launch never opts the user into network translation.
        c.mode = match get(KEY, "profile").as_deref() {
            Some("custom") => 1,
            Some("hunyuan") => 2,
            Some("alternate") => 3,
            Some("gguf") => 4,
            Some("compact") => 5,
            _ => 0,
        };
        c.lang = LANG.iter().position(|&l| l == read("source")).unwrap_or(0);
        c.url = read("url");
        c.model = read("model");
        c.gguf = get(KEY, "gguf").unwrap_or_default();
        c.glossary = read("glossary");
        let raw_key = read("key");
        match protect(&raw_key, true) {
            Ok(decoded) => c.key = decoded,
            Err(_) if !raw_key.is_empty() => c.key_error = true,
            Err(_) => {}
        }
        // One value makes shortcut changes atomic. Older installs saved separate values.
        if let Some(keys) =
            get(KEY, "shortcuts_v2").and_then(|s| serde_json::from_str::<[String; 5]>(&s).ok())
        {
            c.keys = keys;
            return c;
        }
        for (i, action) in ACTIONS.iter().enumerate() {
            if let Some(v) = get(KEY, action)
                .or_else(|| get(V1, action))
                .or_else(|| get(&format!(r"{}\shortcut", OLD), action))
            {
                c.keys[i] = v;
            }
        }
        c
    }
    pub fn set_remote_view(&mut self, enabled: bool) -> Result<()> {
        put("remote_view", if enabled { "1" } else { "0" })?;
        self.remote_view = enabled;
        Ok(())
    }
    pub fn save_keys(&self) -> Result<()> {
        let keys = serde_json::to_string(&self.keys).map_err(|_| "无法保存快捷键")?;
        put("shortcuts_v2", &keys)
    }
    pub fn save(&mut self) -> Result<()> {
        let key = protect(&self.key, false)?;
        for (k, v) in [
            ("key", key.as_str()),
            ("url", &self.url),
            ("model", &self.model),
            ("gguf", &self.gguf),
            ("glossary", &self.glossary),
            ("source", LANG[self.lang]),
            (
                "profile",
                ["local", "custom", "hunyuan", "alternate", "gguf", "compact"][self.mode],
            ),
        ] {
            put(k, v)?
        }
        self.key_error = false;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_roundtrip() {
        let x = "unit-test-测试";
        let p = protect(x, false).unwrap();
        assert_ne!(p, x);
        assert_eq!(protect(&p, true).unwrap(), x);
    }
    #[test]
    fn cache_scope_tracks_language_engine_and_glossary() {
        let c = Config::default();
        let mut changed = c.clone();
        changed.keys[0] = "F8".into();
        changed.remote_view = true;
        assert!(c.same_translation(&changed));
        for other in [
            Config {
                lang: 2,
                ..c.clone()
            },
            Config {
                mode: 3,
                ..c.clone()
            },
            Config {
                glossary: "port=端口".into(),
                ..c.clone()
            },
            Config {
                model: "alternate".into(),
                ..c.clone()
            },
        ] {
            assert!(!c.same_translation(&other));
        }
        assert!(c.local());
        assert_ne!(
            c.model_name(),
            Config {
                mode: 3,
                ..c.clone()
            }
            .model_name()
        );
        let custom = Config {
            mode: 4,
            gguf: "custom.gguf".into(),
            ..c.clone()
        };
        assert!(custom.local());
        assert_eq!(custom.model_name(), "custom.gguf");
        assert!(!custom.same_translation(&c));
    }
}
