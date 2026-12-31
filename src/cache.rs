//! Bounded in-memory LRU with optional bucketed disk persistence for screen
//! translations. Never stores API keys, URLs, manual input, or screenshots.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    time::Instant,
};
const DISK_MAX_ENTRIES: usize = 2048;
const DISK_MAX_BYTES: usize = 1024 * 1024;
// Bump when stricter checks would reject results saved by an earlier build.
const VALIDATION_REVISION: &str = "validation-v6";
pub struct Memory {
    entries: HashMap<String, (String, u64)>,
    order: BTreeMap<u64, String>,
    ephemeral: HashSet<String>,
    tick: u64,
    bytes: usize,
    max: usize,
    dir: Option<PathBuf>,
    bucket: Option<String>,
    dirty: bool,
    last_flush: Option<Instant>,
}
impl Default for Memory {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            ephemeral: HashSet::new(),
            tick: 0,
            bytes: 0,
            max: 4096,
            dir: None,
            bucket: None,
            dirty: false,
            last_flush: None,
        }
    }
}
pub fn bucket_id(cfg: &crate::config::Config) -> String {
    let model = cfg.model_name();
    let mut endpoint = cfg.url.trim().trim_end_matches('/').to_owned();
    // In scheme://host[:port]/path the path is case-sensitive.
    let path = endpoint
        .match_indices('/')
        .nth(2)
        .map_or(endpoint.len(), |(i, _)| i);
    endpoint[..path].make_ascii_lowercase();
    let mut h1 = 0xcbf29ce484222325u64;
    let mut h2 = 0x84222325cbf29ce4u64;
    for part in [
        VALIDATION_REVISION,
        cfg.mode.cache_id(),
        &cfg.lang.to_string(),
        model,
        &endpoint,
        cfg.glossary.trim(),
    ] {
        for b in part.bytes() {
            h1 = (h1 ^ u64::from(b)).wrapping_mul(0x100000001b3);
            h2 = (h2 ^ u64::from(b).rotate_left(3)).wrapping_mul(0x100000001f3);
        }
        h1 = (h1 ^ 0xff).wrapping_mul(0x100000001b3);
        h2 = (h2 ^ 0xfe).wrapping_mul(0x100000001f3);
    }
    format!("{h1:016x}{h2:016x}")
}
pub fn default_disk_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|base| {
        PathBuf::from(base)
            .join("OneKeyScreenTranslate")
            .join("cache")
    })
}
impl Memory {
    pub fn with_disk(dir: PathBuf) -> Self {
        let mut memory = Self::default();
        memory.dir = Some(dir);
        memory
    }
    pub fn switch_bucket(&mut self, id: String) {
        if self.bucket.as_deref() == Some(id.as_str()) {
            return;
        }
        self.flush();
        self.clear();
        self.bucket = Some(id);
        self.load_current();
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.ephemeral.clear();
        self.bytes = 0;
        self.dirty = false;
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn get(&self, key: &str) -> Option<&String> {
        self.entries.get(key).map(|v| &v.0)
    }
    pub fn touch(&mut self, key: &str) -> bool {
        let Some((_, id)) = self.entries.get_mut(key) else {
            return false;
        };
        self.tick += 1;
        if let Some(text) = self.order.remove(id) {
            self.order.insert(self.tick, text);
        }
        *id = self.tick;
        true
    }
    pub fn remove(&mut self, key: &str) {
        if let Some((value, id)) = self.entries.remove(key) {
            self.bytes -= key.len() * 2 + value.len();
            self.order.remove(&id);
            self.ephemeral.remove(key);
        }
    }
    pub fn insert(&mut self, key: String, value: String) {
        self.insert_inner(key, value, false);
    }
    pub fn insert_ephemeral(&mut self, key: String, value: String) {
        self.insert_inner(key, value, true);
    }
    fn insert_inner(&mut self, key: String, value: String, ephemeral: bool) {
        self.remove(&key);
        self.tick += 1;
        self.bytes += key.len() * 2 + value.len();
        if ephemeral {
            self.ephemeral.insert(key.clone());
        } else if self.dir.is_some() {
            self.dirty = true;
        }
        self.order.insert(self.tick, key.clone());
        self.entries.insert(key, (value, self.tick));
        while self.len() > self.max || self.bytes > 8 * 1024 * 1024 {
            let Some((_, key)) = self.order.pop_first() else {
                break;
            };
            self.remove(&key);
        }
    }
    pub fn extend(&mut self, rows: HashMap<String, String>, ephemeral: bool) {
        for (k, v) in rows {
            self.insert_inner(k, v, ephemeral)
        }
    }
    pub fn flush_if_due(&mut self) {
        if self.dirty && self.last_flush.is_none_or(|t| t.elapsed().as_secs() >= 5) {
            self.flush();
        }
    }
    pub fn flush(&mut self) {
        if !self.dirty {
            return;
        }
        let (Some(dir), Some(bucket)) = (&self.dir, &self.bucket) else {
            return;
        };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let target = dir.join(format!("{bucket}.jsonl"));
        let temp = dir.join(format!("{bucket}.tmp"));
        let mut selected = Vec::new();
        let mut total_bytes = 0usize;
        for key in self.order.values().rev() {
            if self.ephemeral.contains(key) || key.chars().count() > 520 {
                continue;
            }
            let Some((val, _)) = self.entries.get(key) else {
                continue;
            };
            let line = match serde_json::to_string(&(key, val)) {
                Ok(s) => s,
                Err(_) => continue,
            };
            if selected.len() >= DISK_MAX_ENTRIES || total_bytes + line.len() + 1 > DISK_MAX_BYTES {
                break;
            }
            total_bytes += line.len() + 1;
            selected.push(line);
        }
        selected.reverse();
        if write_atomic(&temp, &target, &selected).is_ok() {
            self.dirty = false;
            self.last_flush = Some(Instant::now());
        }
    }
    fn load_current(&mut self) {
        let (Some(dir), Some(bucket)) = (&self.dir, &self.bucket) else {
            return;
        };
        let path = dir.join(format!("{bucket}.jsonl"));
        let Ok(file) = std::fs::File::open(path) else {
            return;
        };
        for line in BufReader::new(file)
            .lines()
            .map_while(std::result::Result::ok)
        {
            if let Ok((k, v)) = serde_json::from_str::<(String, String)>(&line) {
                if !k.is_empty() && !v.is_empty() && k.chars().count() <= 520 {
                    self.insert_inner(k, v, false);
                }
            }
        }
        self.dirty = false;
        self.last_flush = Some(Instant::now());
    }
}
fn write_atomic(temp: &Path, target: &Path, lines: &[String]) -> std::io::Result<()> {
    let mut file = std::fs::File::create(temp)?;
    for line in lines {
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
    }
    file.flush()?;
    drop(file);
    let _ = std::fs::remove_file(target);
    std::fs::rename(temp, target)
}
impl Drop for Memory {
    fn drop(&mut self) {
        self.flush();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_identity_tracks_validation_model_and_service_path() {
        use crate::config::Config;
        // Default bucket before translation validation was versioned.
        assert_ne!(
            bucket_id(&Config::default()),
            "fd02aca3d94f58238543beea4f02e24a"
        );
        for mode in [
            crate::config::Profile::Chat,
            crate::config::Profile::Translation,
        ] {
            let mut cfg = Config {
                mode,
                url: "https://Example.org/Team/v1/".into(),
                model: "translator-a".into(),
                ..Config::default()
            };
            let first = bucket_id(&cfg);
            cfg.url = "https://example.org/Team/v1".into();
            assert_eq!(bucket_id(&cfg), first);
            cfg.model = "translator-b".into();
            assert_ne!(bucket_id(&cfg), first);
            cfg.model = "translator-a".into();
            cfg.url = "https://example.org/team/v1".into();
            assert_ne!(bucket_id(&cfg), first);
        }
    }

    #[test]
    fn capacity_keeps_recent_hits() {
        let mut c = Memory::default();
        c.max = 3;
        for s in ["a", "b", "c"] {
            c.insert(s.into(), "内容".into())
        }
        c.touch("a");
        c.insert("d".into(), "另一个".into());
        assert!(c.get("b").is_none());
        assert_eq!(c.len(), 3);
        c.insert("a".into(), "新".into());
        assert_eq!(c.order.len(), 3);
        c.clear();
        assert_eq!(c.bytes, 0);
    }
    #[test]
    fn disk_cache_roundtrip_skips_ephemeral_and_isolates_buckets() {
        let dir = std::env::temp_dir().join(format!("okst-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg1 = crate::config::Config::default();
        let cfg2 = crate::config::Config {
            glossary: "Port=端口".into(),
            ..cfg1.clone()
        };
        assert_ne!(bucket_id(&cfg1), bucket_id(&cfg2));
        {
            let mut m = Memory::with_disk(dir.clone());
            m.switch_bucket(bucket_id(&cfg1));
            m.insert("Settings".into(), "设置".into());
            m.insert_ephemeral("Private input".into(), "隐私内容".into());
            m.flush();
        }
        let path = dir.join(format!("{}.jsonl", bucket_id(&cfg1)));
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(f, "{{broken json").unwrap();
        drop(f);
        let mut reloaded = Memory::with_disk(dir.clone());
        reloaded.switch_bucket(bucket_id(&cfg1));
        assert_eq!(reloaded.get("Settings").map(String::as_str), Some("设置"));
        assert!(reloaded.get("Private input").is_none());
        reloaded.switch_bucket(bucket_id(&cfg2));
        assert!(reloaded.get("Settings").is_none());
        drop(reloaded);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
