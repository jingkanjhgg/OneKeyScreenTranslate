//! Native Vulkan translation for one pinned Tencent Hy-MT2 checkpoint.
//! The same executable runs the local worker. Its private pipes carry
//! prompts and replies, never screen pixels. It opens no network listener.
mod gpu;
mod group;
mod hash;
mod infer;
mod text;
mod worker;
use std::sync::{atomic::AtomicU64, Arc};
pub use worker::{engine_mode, Local};

pub const FILE: &str = "Hy-MT2-1.8B-1.25Bit.gguf";
pub const NAME: &str = "Hy-MT2-1.8B-1.25Bit";
pub const MAX_BATCH: usize = 16;
// Short single prompts can use a smaller backing buffer without changing
// the planning window, maximum answer length, or batch composition.
const SHORT_CONTEXT: u32 = 192;
const SMALL_CONTEXT: u32 = 256;
const SCREEN_CONTEXT: u32 = 640;
const EXTRA: usize = 2048;
type Generation = Option<(Arc<AtomicU64>, u64)>;
