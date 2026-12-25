#[cfg(feature = "atmos")]
pub mod atmos;
pub mod dsp;
pub mod ipc;
pub mod profile;

/// Permanent COM CLSID for the native pure-Rust Tuner Windows APO (`tuner_apo.dll`).
pub const TUNER_APO_CLSID_STR: &str = "{7E4C91A2-3B8F-4D5E-9A14-8C2F6B0D5E41}";

pub const GRAPHIC_EQ_FREQS: [f32; 10] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

pub const GRAPHIC_EQ_LABELS: [&str; 10] = [
    "32", "64", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
];

/// Stable 64-bit FNV-1a hash used to map Windows MMDevice endpoint IDs to lock-free IPC slots.
pub fn device_id_hash(endpoint_id: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in endpoint_id.trim().bytes() {
        let b = byte.to_ascii_lowercase();
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    if hash == 0 {
        1
    } else {
        hash
    }
}

/// Zero-allocation slice helper extracting the bare `{guid}` suffix from `{0.0.0.00000000}.{guid}`.
#[inline]
pub fn extract_endpoint_guid_str(endpoint_id: &str) -> &str {
    let trimmed = endpoint_id.trim();
    if let Some((_, rhs)) = trimmed.rsplit_once('.') {
        if rhs.starts_with('{') && rhs.ends_with('}') {
            return rhs;
        }
    }
    trimmed
}

/// Extract the bare `{guid}` suffix from a full MMDevice endpoint ID like `{0.0.0.00000000}.{guid}`.
pub fn extract_endpoint_guid(endpoint_id: &str) -> String {
    extract_endpoint_guid_str(endpoint_id).to_ascii_lowercase()
}
