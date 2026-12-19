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
pub(crate) use fill_from_words as fill_random;

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn fill_from_words(bytes: &mut [u8; 16]) -> bool {
    for chunk in bytes.as_chunks_mut::<4>().0 {
        chunk.copy_from_slice(&random_word().to_le_bytes());
    }
    true
}

#[cfg(all(test, not(target_arch = "wasm32")))]
fn random_word() -> u32 {
    0x04030201
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn browser_random_words_fill_an_entire_request_identifier() {
    let mut bytes = [0; 16];
    assert!(fill_from_words(&mut bytes));
    assert_eq!(bytes, [1, 2, 3, 4].repeat(4).as_slice());
}
