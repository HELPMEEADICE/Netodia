//! Single-record NCBL v3 upload format used by the desktop listening endpoint.
//! The metadata contains the session cookie. Keep the entire file in memory and send only
//! over HTTPS to the client log service.

use chacha20::ChaCha20;
use chacha20::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use num_bigint::BigUint;

use super::{Error, Result};

const PUBLIC_MODULUS: &[u8] = b"fd90bd466ff9bc8a3fec2fbcf263b90d5c564879fa5d7aab89b31c1d5cb4139d";
const FIXED_HEADER: u16 = 70;
const META_HEADER: u16 = 4;
const FRAME_HEADER: u16 = 6;
const MAX_FRAME: usize = 0x8000;

pub(super) fn encode(metadata: Vec<u8>, record: &str) -> Result<Vec<u8>> {
    let mut key = rand::random::<[u8; 32]>();
    // The desktop wire format restricts the high byte of the per-file key.
    key[0] = rand::random_range(0..=0xa2);
    let mut uuid = rand::random::<[u8; 16]>();
    uuid[6] = (uuid[6] & 0x0f) | 0x40;
    uuid[8] = (uuid[8] & 0x3f) | 0x80;
    encode_file(metadata, record, key, uuid, rand::random())
}

fn encode_file(
    mut metadata: Vec<u8>,
    record: &str,
    key: [u8; 32],
    uuid: [u8; 16],
    sequence: u16,
) -> Result<Vec<u8>> {
    let meta_len = u16::try_from(metadata.len()).map_err(|_| Error::InvalidResponse)?;
    let header_len =
        (FIXED_HEADER + META_HEADER).checked_add(meta_len).ok_or(Error::InvalidResponse)?;
    let mut frame = zstd_frame(record.as_bytes())?;
    let frame_len = u16::try_from(frame.len()).map_err(|_| Error::InvalidResponse)?;
    let sequence = u32::from(sequence).to_le_bytes();

    let wrapped = wrap_key(&key)?;
    apply_cipher(&mut metadata, &wrapped, &uuid)?;
    apply_cipher(&mut frame, &key, &uuid)?;

    let mut file =
        Vec::with_capacity(usize::from(header_len) + usize::from(FRAME_HEADER) + frame.len());
    file.extend_from_slice(b"NCBL");
    file.extend_from_slice(&3_u32.to_le_bytes());
    file.extend_from_slice(&header_len.to_le_bytes());
    file.extend_from_slice(&uuid);
    file.extend_from_slice(&wrapped);
    // One event per upload, so the first and last frame numbers coincide.
    file.extend_from_slice(&sequence);
    file.extend_from_slice(&sequence);
    file.extend_from_slice(&u32::from(FRAME_HEADER + frame_len).to_le_bytes());
    file.extend_from_slice(&0x4343_u16.to_le_bytes());
    file.extend_from_slice(&meta_len.to_le_bytes());
    file.extend_from_slice(&metadata);
    file.extend_from_slice(&frame_len.to_le_bytes());
    file.extend_from_slice(&sequence);
    file.extend_from_slice(&frame);
    Ok(file)
}

fn wrap_key(key: &[u8; 32]) -> Result<[u8; 32]> {
    let modulus = BigUint::parse_bytes(PUBLIC_MODULUS, 16).ok_or(Error::InvalidResponse)?;
    let bytes =
        BigUint::from_bytes_be(key).modpow(&BigUint::from(65537_u32), &modulus).to_bytes_be();
    let mut wrapped = [0; 32];
    wrapped[32 - bytes.len()..].copy_from_slice(&bytes);
    Ok(wrapped)
}

fn apply_cipher(data: &mut [u8], key: &[u8; 32], uuid: &[u8; 16]) -> Result<()> {
    let (nonce, tail) = uuid.split_at(12);
    let counter = u32::from_le_bytes(tail.try_into().map_err(|_| Error::InvalidResponse)?) >> 2;
    let mut cipher = ChaCha20::new_from_slices(key, nonce).map_err(|_| Error::InvalidResponse)?;
    cipher.try_seek(u64::from(counter) * 64).map_err(|_| Error::InvalidResponse)?;
    cipher.try_apply_keystream(data).map_err(|_| Error::InvalidResponse)
}

/// A song event is only a few hundred bytes. One raw Zstandard block (RFC 8878 §3.1)
/// fits in a single NCBL frame without a native compressor or a dictionary.
fn zstd_frame(record: &[u8]) -> Result<Vec<u8>> {
    const OVERHEAD: usize = 12;
    if record.len() > MAX_FRAME - OVERHEAD {
        return Err(Error::InvalidResponse);
    }
    let size = u32::try_from(record.len()).map_err(|_| Error::InvalidResponse)?;
    let mut frame = Vec::with_capacity(OVERHEAD + record.len());
    // Single segment, four-byte content size, no checksum. The final raw block uses bit 0.
    frame.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd, 0xa0]);
    frame.extend_from_slice(&size.to_le_bytes());
    frame.extend_from_slice(&((size << 3) | 1).to_le_bytes()[..3]);
    frame.extend_from_slice(record);
    Ok(frame)
}

#[cfg(test)]
#[path = "tests/ncbl_tests.rs"]
mod tests;
