//! Byte-pair encoding for the pinned Hy-MT2 vocabulary. Special tokens are
//! inserted only by the application, never parsed from translated content.
//! Each merge in this version is assigned id 242 + its rank.
use regex::Regex;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
type R<T> = io::Result<T>;
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "模型词表无效")
}
pub const END: u32 = 120020;
pub const USER: u32 = 120006;
pub const ASSISTANT: u32 = 120007;
pub const START: u32 = 120000;
const TOKENS: usize = 120_818;
// Keep UTF-8 fragments in one arena. This avoids over 120,000 heap
// allocations and the same number of frees on every standby cycle.
struct Pieces {
    data: Vec<u8>,
    offsets: Vec<u32>,
}
impl Pieces {
    fn new() -> Self {
        let mut offsets = Vec::with_capacity(TOKENS + 1);
        offsets.push(0);
        Self {
            data: Vec::with_capacity(1024 * 1024),
            offsets,
        }
    }
    fn push(&mut self, bytes: impl Iterator<Item = R<u8>>) -> R<()> {
        for byte in bytes {
            self.data.push(byte?);
        }
        self.offsets
            .push(u32::try_from(self.data.len()).map_err(|_| invalid())?);
        Ok(())
    }
    fn get(&self, id: u32) -> &[u8] {
        let i = id as usize;
        &self.data[self.offsets[i] as usize..self.offsets[i + 1] as usize]
    }
}
pub struct Text {
    pieces: Pieces,
    first: [u32; 256],
    pairs: HashMap<(u32, u32), u32>,
    parts: Regex,
    split: Regex,
}
fn next_str<'a>(s: &'a [u8], p: &mut usize) -> R<&'a str> {
    let n = u64::from_le_bytes(s.get(*p..*p + 8).ok_or_else(invalid)?.try_into().unwrap());
    if n > 32768 {
        return Err(invalid());
    }
    *p += 8;
    let z = std::str::from_utf8(s.get(*p..*p + n as usize).ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    *p += n as usize;
    Ok(z)
}
impl Text {
    pub(super) fn load(f: &mut File, check: &mut super::hash::Check) -> R<Self> {
        let mut bytes = vec![0; 5_090_208];
        f.read_exact(&mut bytes)?;
        check.add(&bytes).map_err(|_| invalid())?;
        if bytes.get(..8) != Some(b"GGUF\x03\0\0\0") || f.metadata()?.len() != 461860800 {
            return Err(invalid());
        }
        let mut first = [u32::MAX; 256];
        let mut unmap = [0u8; 512];
        let mut j = 256;
        for v in 0..=255 {
            if matches!(v,33..=126|161..=172|174..=255) {
                unmap[v] = v as u8
            } else {
                unmap[j] = v as u8;
                j += 1;
            }
        }
        let mut ids = HashMap::with_capacity(120000);
        let mut pieces = Pieces::new();
        let mut a = 1216;
        for id in 0..TOKENS as u32 {
            let s = next_str(&bytes, &mut a)?;
            if id >= 120000 {
                pieces.push(s.bytes().map(Ok))?;
            } else {
                ids.insert(s, id);
                pieces.push(
                    s.chars()
                        .map(|c| unmap.get(c as usize).copied().ok_or_else(invalid)),
                )?;
            }
            let b = pieces.get(id);
            if b.len() == 1 {
                first[b[0] as usize] = id;
            }
        }
        if pieces.get(END) != "<｜hy_place▁holder▁no▁2｜>".as_bytes()
            || pieces.get(ASSISTANT) != "<｜hy_Assistant｜>".as_bytes()
        {
            return Err(invalid());
        }
        let mut pairs = HashMap::with_capacity(119758);
        a = 2735458;
        for rank in 0..119758 {
            let s = next_str(&bytes, &mut a)?;
            let (x, y) = s.split_once(' ').ok_or_else(invalid)?;
            let l = *ids.get(x).ok_or_else(invalid)?;
            let r = *ids.get(y).ok_or_else(invalid)?;
            let id = rank + 242;
            let merged = pieces.get(id);
            if !merged.starts_with(pieces.get(l))
                || !merged.ends_with(pieces.get(r))
                || merged.len() != pieces.get(l).len() + pieces.get(r).len()
            {
                return Err(invalid());
            }
            pairs.insert((l, r), id);
        }
        Ok(Self{first,pieces,pairs,
            parts:Regex::new(r"\p{N}{1,3}|[一-龥぀-ゟ゠-ヿ]+").unwrap(),
            split:Regex::new(r#"[!\x22#$%&'()*+,\-./:;<=>?@\[\\\]^_\x60{|}~][A-Za-z]+|[^\r\n\p{L}\p{P}\p{S}]?[\p{L}\p{M}]+| ?[\p{P}\p{S}]+[\r\n]*|\s*[\r\n]+|\s+|."#).unwrap()})
    }
    fn merge(&self, s: &str, out: &mut Vec<u32>) -> R<()> {
        let first = out.len();
        for b in s.bytes() {
            let id = self.first[b as usize];
            if id == u32::MAX {
                return Err(invalid());
            }
            out.push(id);
        }
        while out.len() > first + 1 {
            let mut best = (u32::MAX, 0);
            for i in first..out.len() - 1 {
                if let Some(&id) = self.pairs.get(&(out[i], out[i + 1])) {
                    if id < best.0 {
                        best = (id, i)
                    }
                }
            }
            if best.0 == u32::MAX {
                break;
            }
            out[best.1] = best.0;
            out.remove(best.1 + 1);
        }
        Ok(())
    }
    fn latin(&self, s: &str, out: &mut Vec<u32>) -> R<()> {
        let mut p = 0;
        while p < s.len() {
            let m = self.split.find_at(s, p).ok_or_else(invalid)?;
            if m.start() != p {
                return Err(invalid());
            }
            let mut e = m.end();
            if e < s.len() && e > p + 1 && s[p..e].ends_with("  ") && s[p..e].trim().is_empty() {
                e -= 1;
            }
            self.merge(&s[p..e], out)?;
            p = e;
        }
        Ok(())
    }
    pub fn prompt(&self, text: &str) -> R<Vec<u32>> {
        let mut out = vec![START, USER];
        if text.len() > 65536 {
            return Err(invalid());
        }
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut p = 0;
        for m in self.parts.find_iter(&text) {
            self.latin(&text[p..m.start()], &mut out)?;
            self.merge(m.as_str(), &mut out)?;
            p = m.end();
        }
        self.latin(&text[p..], &mut out)?;
        out.push(ASSISTANT);
        Ok(out)
    }
    pub fn bytes(&self, id: u32) -> &[u8] {
        self.pieces.get(id)
    }
    pub fn output(&self, ids: &[u32]) -> R<String> {
        let bytes = ids
            .iter()
            .flat_map(|&id| self.bytes(id).iter().copied())
            .collect::<Vec<_>>();
        String::from_utf8(bytes).map_err(|_| invalid())
    }
    pub fn related(&self, content: &str, out: &mut Vec<u32>) -> R<()> {
        for part in content
            .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '%' | '-'))
            .filter(|z| !z.is_empty())
        {
            self.merge(part, out)?;
            self.merge(&format!(" {part}"), out)?;
        }
        Ok(())
    }
    // Retain the whole input vocabulary. Only the output projection
    // is narrowed. Keep every token containing a CJK
    // ideograph, byte fallbacks and common punctuation.
    // Add the caller's actual input and glossary tokens for each group.
    pub fn candidates(&self) -> Vec<u32> {
        let mut out = vec![END, 120001, USER, ASSISTANT];
        for i in 0..120000 {
            let take = match std::str::from_utf8(self.bytes(i)) {
                Ok(s) if s.chars().any(|c| matches!(c, '\u{3400}'..='\u{9fff}')) => true,
                Ok(s) => {
                    i < 1600
                        || (i < 18000 && !s.chars().any(|c| c.is_alphabetic()))
                        || (s.chars().count() == 1 && !s.is_ascii() && i < 40000)
                }
                Err(_) => true,
            };
            if take {
                out.push(i)
            }
        }
        out
    }
}
