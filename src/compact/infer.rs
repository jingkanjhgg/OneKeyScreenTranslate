//! Runtime for the fixed 32-layer, 2,048-wide dense Hy-MT2 model.
//! All offsets are specific to the pinned file. STEP metadata at word
//! 64 in staging follows the 64 input row offsets. Only selected positions
//! receive a vocabulary projection and only final token IDs return to CPU.
use super::{
    gpu::{Compute, R},
    text::{Text, START},
};
use std::{
    fs::File,
    io::{Read, Seek},
    os::windows::fs::FileExt,
    path::Path,
};
const EMB: u64 = 5_098_400;
const BODY: u64 = 208_072_640;
const BYTES: usize = 253_788_160;
const HEAD: usize = BYTES + 8192;
const ROW: usize = 1680;
// Each row holds 8 groups of 256 nibbles with eight half scales per group.
const PACKED: usize = 1152;
const STRIDE: u32 = 1_982_720;
pub(super) const MICRO: usize = 64;
// One u32 per token embedding address, then 1,024 words per path.
// A half MiB also accommodates 312 new Q6_K embeddings in one upload.
const RUN_IO: usize = 512 * 1024;
const _: () = assert!(RUN_IO >= 4 * MICRO * (1 + 1024) && RUN_IO >= ROW);
pub struct Step<'a> {
    pub id: u32,
    pub path: &'a [u16],
    pub sample: bool,
}
pub struct Model {
    pub tok: Text,
    file: File,
    g: Compute,
    vocab: Vec<u32>,
    base: usize,
    cap: u32,
    replay_tokens: u32,
}
impl Model {
    pub fn open(path: &Path, cancelled: impl Fn() -> bool) -> R<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        let mut file = File::options()
            .read(true)
            .share_mode(1)
            .open(path.join(super::FILE))?;
        let mut check = super::hash::Check::new()?;
        let tok = Text::load(&mut file, &mut check)?;
        let mut vocab = tok.candidates();
        vocab.sort_unstable();
        let cap = super::SHORT_CONTEXT;
        // The prompt start marker is used for input only. Its embedding
        // must never enter the output projection.
        let start_slot = vocab.len() + super::EXTRA;
        let n = HEAD + (start_slot + 1) * PACKED;
        if cancelled() {
            return Err("已停止".into());
        }
        let mut g = Compute::new([
            n as u64,
            (MICRO * (17408 + 3072) * 4) as u64,
            65536 * cap as u64,
        ])?;
        macro_rules! kernel {
            ($name:literal) => {
                g.pipeline(
                    $name,
                    include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/src/compact/shaders/spv/",
                        $name,
                        ".spv"
                    )),
                )?
            };
        }
        kernel!("mapper");
        kernel!("project");
        g.check_layout()?;
        kernel!("attn");
        kernel!("embed");
        kernel!("fast");
        kernel!("logits");
        kernel!("batch");
        kernel!("norm");
        kernel!("prepack");
        kernel!("q8");
        kernel!("reorder");
        kernel!("rope");
        kernel!("top");
        kernel!("vec");
        file.read_exact(&mut g.host()[..8192])?;
        g.start()?;
        g.copy_weights(0, BYTES as u64, 8192);
        g.upload(8192, &mut check)?;

        // Keep the source window unchanged for hashing. The row numbers
        // occupy the unused tail of the same 4 MiB staging allocation.
        let step = g.host().len() / (ROW + 4);
        let mut wrote = 0;
        for first in (0..120818).step_by(step) {
            if cancelled() {
                return Err("已停止".into());
            }
            let count = (120818 - first).min(step);
            let bytes = count * ROW;
            let (window, indices) = g.host().split_at_mut(bytes);
            file.read_exact(window)?;
            let rows = vocab[wrote..].partition_point(|&id| (id as usize) < first + count);
            let (offsets, _) = indices.as_chunks_mut::<4>();
            for (dst, &id) in offsets[..rows].iter_mut().zip(&vocab[wrote..wrote + rows]) {
                *dst = (id - first as u32).to_le_bytes();
            }
            if rows != 0 {
                g.start()?;
                project(&g, wrote, rows, bytes / 4);
                g.upload(bytes, &mut check)?;
                wrote += rows;
            } else {
                check.add(window)?;
            }
        }
        assert_eq!(wrote, vocab.len());
        if file.stream_position()? != BODY {
            return Err("模型布局不匹配".into());
        }
        // Two independent windows per layer. Each holds whole tensors,
        // including raw norm weights. Every dispatch writes disjoint bytes.
        for layer in 0..32u32 {
            if cancelled() {
                return Err("已停止".into());
            }
            for (range, tensors) in layer_windows() {
                let bytes = range.len() * 4;
                file.read_exact(&mut g.host()[..bytes])?;
                g.start()?;
                for &(ptr, dst, n, rows) in tensors {
                    let src = ptr - range.start;
                    let dst = layer * STRIDE + dst;
                    if n == 0 {
                        g.copy_weights(src as u64 * 4, dst as u64 * 4, rows as u64);
                    } else {
                        let tiles = rows * n / 16;
                        g.invoke("reorder", [tiles / 4, 1, 1], &[dst, n, tiles, src * 2]);
                    }
                }
                g.upload(bytes, &mut check)?;
            }
        }
        check.verify()?;
        // Large transfers are finished. Release the 4 MiB host staging area
        // and keep just one small bidirectional mapping for inference.
        g.finish_uploads(RUN_IO as u64)?;
        read_row(&file, START, &mut g.host()[..ROW])?;
        pack_rows(&g, start_slot, 1)?;
        Ok(Self {
            tok,
            file,
            g,
            base: vocab.len(),
            vocab,
            cap,
            replay_tokens: 0,
        })
    }
    pub fn resize(&mut self, cap: u32) -> R<()> {
        self.replay_tokens = 0;
        self.g.capacity(cap as u64 * 65536)?;
        self.cap = cap;
        Ok(())
    }
    pub fn activate(&mut self, mut ids: Vec<u32>) -> R<()> {
        self.replay_tokens = 0;
        self.vocab.truncate(self.base);
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|&id| id < 120000 && self.vocab.binary_search(&id).is_err());
        if ids.len() > super::EXTRA {
            return Err("vocab capacity".into());
        }
        for chunk in ids.chunks(RUN_IO / ROW) {
            let (staging, _) = self.g.host().as_chunks_mut::<ROW>();
            for (&id, data) in chunk.iter().zip(staging) {
                read_row(&self.file, id, data)?;
            }
            pack_rows(&self.g, self.vocab.len(), chunk.len())?;
            self.vocab.extend_from_slice(chunk);
        }
        Ok(())
    }
    pub fn step(&mut self, items: &[Step<'_>]) -> R<Vec<u32>> {
        let nt = items.len() as u32;
        if items.is_empty() || items.len() > MICRO {
            return Err("context".into());
        }
        let g = &mut self.g;
        let mut sampled = Vec::new();
        for (t, step) in items.iter().enumerate() {
            let id = step.id;
            if id >= 120818
                || step.path.is_empty()
                || step.path.len() > 1536
                || step.path.iter().any(|&slot| slot as u32 >= self.cap)
            {
                return Err("token or slot".into());
            }
            // All prompt tokens were uploaded by activate, and generated
            // ids come from this very projection. Reuse the resident four-bit
            // row instead of seeking and uploading 1,680 bytes per token.
            let slot = if id == START {
                self.base + super::EXTRA
            } else {
                self.vocab[..self.base]
                    .binary_search(&id)
                    .or_else(|_| {
                        self.vocab[self.base..]
                            .binary_search(&id)
                            .map(|i| i + self.base)
                    })
                    .map_err(|_| "missing embedding")?
            };
            let host = g.host();
            let address = (HEAD + slot * PACKED) as u32;
            host[4 * t..4 * t + 4].copy_from_slice(&address.to_le_bytes());
            let offset = 4 * (MICRO + t * 1024);
            let control =
                ((*step.path.last().unwrap()) as u32) | ((step.path.len() as u32 - 1) << 16);
            host[offset..offset + 4].copy_from_slice(&control.to_le_bytes());
            let (path, _) = host[offset + 4..].as_chunks_mut::<2>();
            for (buf, idx) in path.iter_mut().zip(step.path) {
                *buf = idx.to_le_bytes();
            }
            if step.sample {
                sampled.push(t as u32)
            }
        }
        // The shape, output rows and push constants are identical on
        // consecutive decode steps of the same width. Reuse only within
        // this projection and KV layout. Input data is rewritten above.
        let full = sampled.len() == items.len();
        if full && self.replay_tokens == nt {
            g.submit()?;
        } else {
            self.replay_tokens = 0;
            self.record(nt, &sampled, full)?;
            if full {
                self.replay_tokens = nt;
            }
        }
        let mut out = Vec::with_capacity(sampled.len());
        for i in 0..sampled.len() {
            let host = self.g.host();
            let idx = u32::from_le_bytes(host[i * 8..i * 8 + 4].try_into().unwrap());
            let best = f32::from_le_bytes(host[i * 8 + 4..i * 8 + 8].try_into().unwrap());
            let picked = *self.vocab.get(idx as usize).ok_or("invalid token")?;
            if !best.is_finite() {
                return Err("invalid logits".into());
            }
            out.push(picked)
        }
        Ok(out)
    }
    fn record(&self, nt: u32, sampled: &[u32], reusable: bool) -> R<()> {
        let g = &self.g;
        let single = nt == 1;
        let (name, b, div) = if single {
            ("vec", 1, 8)
        } else {
            ("fast", 16, 16)
        };
        let prep = |offset, n| {
            if single {
                g.invoke("q8", [n, 1, 1], &[offset]);
            } else {
                g.invoke("prepack", [4, n / 4, nt.div_ceil(16)], &[offset, nt]);
            }
            g.sync();
        };
        g.begin(reusable)?;
        g.invoke("embed", [8, nt, 1], &[nt]);
        g.sync();
        for layer in 0..32 {
            let o = layer * STRIDE;
            let m = |ptr, from, to, steps, out: u32| {
                g.invoke(
                    name,
                    [out / div, nt.div_ceil(b), 1],
                    &[o + ptr, from, to, steps, nt],
                )
            };
            g.invoke("norm", [nt, 1, 1], &[o + 430208, (layer != 0) as u32]);
            g.sync();
            prep(2048, 32);
            // Q, K and V share the input and the same row width.
            m(0, 2048, 4096, 1, 3072);
            g.sync();
            g.invoke("rope", [20, nt, 1], &[layer, 0, self.cap]);
            g.sync();
            g.invoke("attn", [16, nt, 1], &[layer, 0, self.cap]);
            g.sync();
            prep(7168, 32);
            m(258048, 7168, 9216, 1, 2048);
            g.sync();
            g.invoke("norm", [nt, 1, 1], &[o + 1980672, 1]);
            g.sync();
            prep(2048, 32);
            // The attention intermediates are dead after norm. Reuse their slots
            // for the two MLP projections, then pack the result before writing residual.
            m(948480, 2048, 4096, 1, 12288);
            g.sync();
            prep(4096, 96);
            m(432384, 4096, 9216, 3, 2048);
            g.sync();
        }
        if !sampled.is_empty() {
            let count = self.vocab.len() as u32;
            // Two words per 8 scores, starting at 4096 in a 17408-word row.
            if sampled.len() > 32 || count > 53248 {
                return Err("projection".into());
            }
            let mut args = [0; 11];
            args[0] = HEAD as u32;
            args[1] = count;
            for (i, &t) in sampled.iter().enumerate() {
                args[2 + i / 4] |= t << (8 * (i % 4));
            }
            let n = count.div_ceil(8);
            g.invoke("norm", [nt, 1, 1], &[BYTES as u32 / 4, 1]);
            g.sync();
            // Share a pass over the vocabulary between three output rows.
            // An individual translation keeps the cheaper single-row kernel.
            if sampled.len() == 1 {
                g.invoke("logits", [n, 1, 1], &args);
            } else {
                args[10] = sampled.len() as u32;
                g.invoke("batch", [n, args[10].div_ceil(3), 1], &args);
            }
            g.sync();
            g.invoke("top", [sampled.len() as u32, 1, 1], &[n]);
        }
        g.flush()
    }
}

// (file word, device word, blocks per row, rows). A zero block count
// denotes a raw norm tensor whose final field counts bytes. Upload Q/K/V
// and gate/up contiguously so each set needs just one matrix dispatch.
// Device norm offsets are also used by rope.comp.
type Tensor = (u32, u32, u32, u32);
fn layer_windows() -> [(std::ops::Range<u32>, &'static [Tensor]); 2] {
    [
        (
            0..948480,
            &[
                (0, 172032, 8, 512),
                (43008, 430080, 0, 8704),
                (45184, 258048, 8, 2048),
                (217216, 0, 8, 2048),
                (389248, 432256, 0, 512),
                (389376, 215040, 8, 512),
                (432384, 432384, 24, 2048),
            ],
        ),
        (
            948480..STRIDE,
            &[
                (948480, 948480, 8, 6144),
                (1464576, 1980672, 0, 8192),
                (1466624, 1464576, 8, 6144),
            ],
        ),
    ]
}
fn project(g: &Compute, offset: usize, rows: usize, indices: usize) {
    g.invoke(
        "project",
        [rows as u32 * 2, 1, 1],
        &[((HEAD + offset * PACKED) / 4) as u32, indices as u32],
    );
}
fn pack_rows(g: &Compute, offset: usize, rows: usize) -> R<()> {
    g.start()?;
    project(g, offset, rows, 0);
    g.flush()
}
fn read_row(file: &File, id: u32, row: &mut [u8]) -> R<()> {
    let pos = EMB + id as u64 * ROW as u64;
    let mut written = 0;
    while written < row.len() {
        let n = file.seek_read(&mut row[written..], pos + written as u64)?;
        if n == 0 {
            return Err("模型词向量不完整".into());
        }
        written += n;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uploads_cover_exactly_the_original_checkpoint() {
        let mut pos = 0;
        let mut destinations = Vec::new();
        for (range, tensors) in layer_windows() {
            assert_eq!(pos, range.start);
            assert!(range.len() * 4 <= 4 * 1024 * 1024);
            for &(start, dst, blocks, rows) in tensors {
                assert_eq!(start, pos);
                if blocks == 0 {
                    assert_eq!(rows % 4, 0);
                    pos += rows / 4;
                } else {
                    assert_eq!(blocks * rows % 64, 0);
                    pos += blocks * rows * 42 / 4;
                }
                destinations.push((dst, pos - start));
            }
            assert_eq!(range.end, pos);
        }
        destinations.sort_unstable();
        let mut next = 0;
        for (dst, words) in destinations {
            assert_eq!(next, dst);
            next += words;
        }
        assert_eq!(next, STRIDE);
        assert_eq!(pos * 32 * 4, BYTES as u32);
        assert_eq!(EMB + 120818 * ROW as u64, BODY);
        assert_eq!(BODY + BYTES as u64, 461860800);
    }
}
