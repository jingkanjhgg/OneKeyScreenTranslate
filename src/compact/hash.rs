// Verify the exact upstream file while reading each part once. The inference
// layout is specific to this revision of the 1.25-bit GGUF.
use super::gpu::R;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Security::Cryptography::{
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData, BCRYPT_HASH_HANDLE,
    BCRYPT_SHA256_ALG_HANDLE,
};
const EXPECTED: [u8; 32] = [
    0xcc, 0x49, 0x7f, 0xe8, 0xf0, 0x33, 0xb5, 0x2b, 0x3b, 0x8b, 0x00, 0xa7, 0x66, 0x9e, 0x96, 0x61,
    0x43, 0x54, 0x32, 0xf9, 0xd4, 0xcd, 0x43, 0xf7, 0xed, 0x24, 0x40, 0x0c, 0x01, 0x50, 0x7a, 0x93,
];
pub(super) struct Check(BCRYPT_HASH_HANDLE);
impl Check {
    pub(super) fn new() -> R<Self> {
        let mut handle = null_mut();
        if unsafe {
            BCryptCreateHash(
                BCRYPT_SHA256_ALG_HANDLE,
                &mut handle,
                null_mut(),
                0,
                null(),
                0,
                0,
            )
        } < 0
        {
            return Err("无法开始模型校验".into());
        }
        Ok(Self(handle))
    }
    pub(super) fn add(&mut self, bytes: &[u8]) -> R<()> {
        let len = u32::try_from(bytes.len())?;
        if unsafe { BCryptHashData(self.0, bytes.as_ptr(), len, 0) } < 0 {
            return Err("读取模型校验信息失败".into());
        }
        Ok(())
    }
    pub(super) fn verify(self) -> R<()> {
        let mut digest = [0u8; 32];
        if unsafe { BCryptFinishHash(self.0, digest.as_mut_ptr(), 32, 0) } < 0 || digest != EXPECTED
        {
            return Err("轻量模型校验失败，请重新下载官方 1.25 位模型".into());
        }
        Ok(())
    }
}
impl Drop for Check {
    fn drop(&mut self) {
        unsafe {
            BCryptDestroyHash(self.0);
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn reject_wrong_file() {
        let mut h = super::Check::new().unwrap();
        h.add(b"GGUF").unwrap();
        assert!(h.verify().is_err());
    }
}
