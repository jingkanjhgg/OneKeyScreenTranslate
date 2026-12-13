//! Bounded in-memory LRU. The worker owns this cache, and only request lookups
//! affect recency. Rendering the whole page never touches the eviction order.
use std::collections::{BTreeMap, HashMap};
pub struct Memory {
    entries: HashMap<String, (String, u64)>,
    order: BTreeMap<u64, String>,
    tick: u64,
    bytes: usize,
    max: usize,
}
impl Default for Memory {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            tick: 0,
            bytes: 0,
            max: 4096,
        }
    }
}
impl Memory {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.bytes = 0;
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
        }
    }
    pub fn insert(&mut self, key: String, value: String) {
        self.remove(&key);
        self.tick += 1;
        self.bytes += key.len() * 2 + value.len();
        self.order.insert(self.tick, key.clone());
        self.entries.insert(key, (value, self.tick));
        while self.len() > self.max || self.bytes > 8 * 1024 * 1024 {
            let Some((_, key)) = self.order.pop_first() else {
                break;
            };
            self.remove(&key);
        }
    }
    pub fn extend(&mut self, rows: HashMap<String, String>) {
        for (k, v) in rows {
            self.insert(k, v)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capacity_keeps_recent_hits() {
        let mut c = Memory {
            max: 3,
            ..Memory::default()
        };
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
}
