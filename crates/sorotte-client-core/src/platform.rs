//! The browser supplies entropy and wall time. Media observations use the
//! caller's monotonic clock on both platforms.
#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "sorotte")]
unsafe extern "C" {
    safe fn random_word() -> u32;
    pub(crate) safe fn unix_seconds() -> f64;
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn fill_random(bytes: &mut [u8; 16]) -> bool {
    getrandom::fill(bytes).is_ok()
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn fill_random(bytes: &mut [u8; 16]) -> bool {
    for chunk in bytes.as_chunks_mut::<4>().0 {
        chunk.copy_from_slice(&random_word().to_le_bytes());
    }
    true
}
