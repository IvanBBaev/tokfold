//! One digest line per (input, profile), so that a native build and a wasm32 build of
//! `tokfold-core` can be compared byte for byte. `compare.mjs` runs both.
//!
//! The root workspace forbids unsafe code, and this crate is outside it for that reason:
//! the module's exports need `#[unsafe(no_mangle)]`. They exist in the wasm32 build only,
//! and every other build of this crate forbids unsafe code too.
#![cfg_attr(not(target_arch = "wasm32"), forbid(unsafe_code))]

use std::fmt::Write as _;

use tokfold_core::{Compressor, Config, Profile, format::sha256};

/// The profiles a digest is taken under. The index is the `profile` argument of [`digest`].
const PROFILES: [Profile; 3] = [
    Profile::Conservative,
    Profile::Balanced,
    Profile::Aggressive,
];

/// How many profiles there are.
#[must_use]
pub const fn profile_count() -> usize {
    PROFILES.len()
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// The digest of one pass: the encoder that won, then the length and SHA-256 of the
/// rendering, of the archive and of the JSON decoded from the rendering, whether the
/// archive gave the input back, and the statistics with every candidate's verdict. A
/// rejected input gives the error text instead.
///
/// # Panics
/// When `profile` is not below [`profile_count`].
#[must_use]
pub fn digest(input: &[u8], profile: usize) -> String {
    let engine = Compressor::new(Config::builder().profile(PROFILES[profile]).build());
    let artifact = match engine.compress(input) {
        Ok(artifact) => artifact,
        Err(e) => return format!("rejected: {e}"),
    };
    let stats = &artifact.stats;
    let mut out = format!(
        "encoder={:?} rendering={}:{} archive={}:{}",
        stats.encoder,
        artifact.rendering.len(),
        hex(&sha256(artifact.rendering.as_bytes())),
        artifact.archive.len(),
        hex(&sha256(&artifact.archive)),
    );
    let _ = match engine.decode(artifact.rendering.as_bytes()) {
        Ok(d) => write!(
            out,
            " decoded={}:{}",
            d.json().len(),
            hex(&sha256(d.json().as_bytes()))
        ),
        Err(e) => write!(out, " decode-error={e}"),
    };
    let _ = match engine.decompress(&artifact.archive) {
        Ok(original) => write!(out, " restored={}", original == input),
        Err(e) => write!(out, " restore-error={e}"),
    };
    let _ = write!(
        out,
        " tokens={}->{} bytes={}->{} gate-rejected={}",
        stats.est_tokens_before,
        stats.est_tokens_after,
        stats.bytes_before,
        stats.bytes_after,
        stats.gate_rejected_candidate,
    );
    for c in &stats.candidates {
        let _ = write!(
            out,
            " [{:?} {:?} {:?} {:?}]",
            c.encoder, c.verdict, c.est_tokens, c.bytes
        );
    }
    out
}

/// The functions `compare.mjs` calls. A buffer crosses the boundary as a pointer and a
/// length, and is always a boxed slice of exactly that length.
#[cfg(target_arch = "wasm32")]
mod exports {
    /// How many profiles the host has to loop over.
    #[unsafe(no_mangle)]
    pub extern "C" fn probe_profiles() -> usize {
        super::profile_count()
    }

    /// Allocates `len` zeroed bytes for the host to fill with an input.
    #[unsafe(no_mangle)]
    pub extern "C" fn probe_alloc(len: usize) -> *mut u8 {
        Box::into_raw(vec![0u8; len].into_boxed_slice()).cast()
    }

    /// Runs one pass over a buffer from [`probe_alloc`] and frees it. Returns
    /// `pointer << 32 | length` of the UTF-8 digest, which the host reads and then gives
    /// to [`probe_free`].
    ///
    /// # Safety
    /// `ptr` and `len` must be a buffer from `probe_alloc(len)` that was not yet freed.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn probe_run(ptr: *mut u8, len: usize, profile: usize) -> u64 {
        // SAFETY: the caller passes a live boxed slice, and ownership moves here.
        let input = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) };
        let text = super::digest(&input, profile)
            .into_bytes()
            .into_boxed_slice();
        let text_len = text.len() as u64;
        let text_ptr = Box::into_raw(text).cast::<u8>() as usize as u64;
        (text_ptr << 32) | text_len
    }

    /// Frees a digest returned by [`probe_run`].
    ///
    /// # Safety
    /// `ptr` and `len` must come from one `probe_run` result, and be passed once.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn probe_free(ptr: *mut u8, len: usize) {
        // SAFETY: the caller passes a live boxed slice, and ownership moves here.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
    }
}
