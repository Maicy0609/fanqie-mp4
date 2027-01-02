//! AES-CBC / gzip / 章节解密。移植自 fanqie-api-collection
//! `crates/fqapi-core/src/crypto.rs` 与 `device/crypto.rs`
//! （GPL-3.0）；gzip 换 miniz_oxide 纯 Rust 实现（zlib 原生
//! 库上不了 xtensa）。压缩字节与 zlib 不逐字节相同：注册
//! 链的 stub 是对自家压缩字节取 MD5、device_register 体
//! 由上游 inflate，两处都不要求与 zlib 同字节；真机联调
//! 时复核（见 docs/direct-mode.md 未验证项）。

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use aes::Aes128;
use base64::Engine as _;
use sha2::{Digest, Sha512};

pub const BLOCK: usize = 16;
/// gzip 膨胀上限（章节正文量级远小于此，防畸形响应吃光 RAM）。
pub const MAX_GUNZIP_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: write_volatile on a valid &mut reference is always sound.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
}

pub fn pkcs7_pad(data: &[u8], block: usize) -> Vec<u8> {
    let pad = block - (data.len() % block);
    let mut out = Vec::with_capacity(data.len() + pad);
    out.extend_from_slice(data);
    out.extend(core::iter::repeat_n(pad as u8, pad));
    out
}

/// 宽松 unpad（上游正文解密兼容口径，与服务端一致）。
pub fn pkcs7_unpad(data: &[u8], max: usize) -> &[u8] {
    if data.is_empty() {
        return data;
    }
    let pad = data[data.len() - 1] as usize;
    if pad > 0 && pad <= max && pad <= data.len() {
        return &data[..data.len() - pad];
    }
    data
}

pub fn pkcs7_unpad_strict(data: &[u8], block: usize) -> Result<&[u8], String> {
    if data.is_empty() {
        return Err("pkcs7: empty input".into());
    }
    if !data.len().is_multiple_of(block) {
        return Err(format!(
            "pkcs7: input length {} not a multiple of block {block}",
            data.len()
        ));
    }
    let pad = data[data.len() - 1] as usize;
    if pad == 0 || pad > block || pad > data.len() {
        return Err(format!("pkcs7: invalid pad length {pad}"));
    }
    if !data[data.len() - pad..].iter().all(|&b| b as usize == pad) {
        return Err("pkcs7: pad bytes disagree".into());
    }
    Ok(&data[..data.len() - pad])
}

/// AES-128-CBC 加密，data 须块对齐。
pub fn aes_cbc_encrypt(data: &[u8], key: &[u8], iv: &[u8]) -> Vec<u8> {
    debug_assert!(data.len().is_multiple_of(BLOCK));
    let mut out = data.to_vec();
    let mut enc = cbc::Encryptor::<Aes128>::new_from_slices(key, iv).expect("aes128 cbc key/iv");
    for chunk in out.chunks_mut(BLOCK) {
        enc.encrypt_block_mut(GenericArray::from_mut_slice(chunk));
    }
    out
}

pub fn aes_cbc_decrypt(data: &[u8], key: &[u8], iv: &[u8]) -> Vec<u8> {
    debug_assert!(data.len().is_multiple_of(BLOCK));
    let mut out = data.to_vec();
    let mut dec = cbc::Decryptor::<Aes128>::new_from_slices(key, iv).expect("aes128 cbc key/iv");
    for chunk in out.chunks_mut(BLOCK) {
        dec.decrypt_block_mut(GenericArray::from_mut_slice(chunk));
    }
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

/// gzip 压缩（miniz_oxide deflate + gzip 帧）。
pub fn gzip(data: &[u8]) -> Vec<u8> {
    let deflated = miniz_oxide::deflate::compress_to_vec(data, 6);
    let mut out = Vec::with_capacity(deflated.len() + 18);
    out.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&deflated);
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// gzip 解压，带膨胀上限。
pub fn gunzip_capped(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return Err("gunzip: bad header".into());
    }
    // 跳过可选字段（FEXTRA/FNAME/FCOMMENT/FHCRC）。
    let flg = data[3];
    let mut pos = 10usize;
    if flg & 0x04 != 0 {
        if pos + 2 > data.len() {
            return Err("gunzip: truncated extra".into());
        }
        let xlen = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    for bit in [0x08u8, 0x10] {
        if flg & bit != 0 {
            while pos < data.len() && data[pos] != 0 {
                pos += 1;
            }
            pos += 1;
        }
    }
    if flg & 0x02 != 0 {
        pos += 2;
    }
    if pos + 8 > data.len() {
        return Err("gunzip: truncated".into());
    }
    let deflated = &data[pos..data.len() - 8];
    miniz_oxide::inflate::decompress_to_vec_with_limit(deflated, limit)
        .map_err(|e| format!("gunzip: {e:?}"))
}

/// 章节正文解密：base64 -> [iv:16][ct] -> AES-128-CBC ->
/// 去 pad -> 明文带 gzip 魔数时 inflate。
pub fn decrypt_upstream(encrypted_b64: &str, secret_key_hex: &str) -> Result<Vec<u8>, String> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(encrypted_b64)
        .map_err(|e| format!("base64: {e}"))?;
    if raw.len() < 16 {
        return Err(format!("ciphertext too short: {}", raw.len()));
    }
    let key = hex::decode(secret_key_hex).map_err(|_| String::from("bad secret key"))?;
    if key.len() != 16 {
        return Err("bad secret key".into());
    }
    let (iv, ct) = raw.split_at(16);
    if !ct.len().is_multiple_of(BLOCK) {
        return Err(format!("ciphertext not block-aligned: {}", ct.len()));
    }
    let pt = aes_cbc_decrypt(ct, &key, iv);
    let pt = pkcs7_unpad(&pt, BLOCK).to_vec();
    if pt.len() >= 2 && pt[0] == 0x1f && pt[1] == 0x8b {
        return gunzip_capped(&pt, MAX_GUNZIP_BYTES);
    }
    Ok(pt)
}

// ---- 设备注册加密（device/crypto.rs 移植，随机数注入）----

const TT_FIXED_STRING_B64: &str =
    "TdTC5rgxYgkOUrPHpnM7pByyRiuCmrWKGWs521cXdST0m69/COjWjSanLjfBqVovHwWlGJKu8pSXMrYqOKrdWA==";
const TT_MAGIC: [u8; 6] = [0x74, 0x63, 0x05, 0x10, 0x00, 0x00];
const REGISTER_KEY_MASTER_HEX: &str = "ac25c67ddd8f38c1b37a2348828e222e";
const REGISTER_KEY_REQ_KEY_B64: &str = "rCXGfd2POMGzeiNIgo4iLg==";

/// device_register 请求体加密：
/// key/iv = SHA512(SHA512(random32) + fixed)[0:16],[16:32]，
/// 输出 magic + random32 + AES-128-CBC(PKCS7(SHA512(data)+data))。
pub fn tt_encrypt(data: &[u8], random32: [u8; 32]) -> Result<Vec<u8>, String> {
    let fixed = base64::engine::general_purpose::STANDARD
        .decode(TT_FIXED_STRING_B64)
        .map_err(|e| e.to_string())?;
    let mut inner = Sha512::digest(random32);
    let mut hasher = Sha512::new();
    hasher.update(inner.as_slice());
    wipe(&mut inner);
    hasher.update(&fixed);
    let mut hv = hasher.finalize();
    let mut aes_key = hv[0..16].to_vec();
    let mut aes_iv = hv[16..32].to_vec();
    wipe(&mut hv);

    let data_hash = Sha512::digest(data);
    let mut hashed = data_hash.to_vec();
    hashed.extend_from_slice(data);
    let padded = pkcs7_pad(&hashed, 16);
    let enc = aes_cbc_encrypt(&padded, &aes_key, &aes_iv);
    wipe(&mut aes_key);
    wipe(&mut aes_iv);

    let mut out = TT_MAGIC.to_vec();
    out.extend_from_slice(&random32);
    out.extend_from_slice(&enc);
    Ok(out)
}

/// registerkey 响应 data.key -> secret_key 原始字节。
pub fn decrypt_register_key(encrypted_key_b64: &str) -> Result<Vec<u8>, String> {
    let data = base64::engine::general_purpose::STANDARD
        .decode(encrypted_key_b64)
        .map_err(|e| e.to_string())?;
    if data.len() < 16 {
        return Err(format!("registerkey data too short: {}", data.len()));
    }
    let mut key = hex::decode(REGISTER_KEY_MASTER_HEX).expect("master key");
    let (iv, ct) = data.split_at(16);
    if ct.is_empty() {
        return Err("registerkey ciphertext empty".into());
    }
    if !ct.len().is_multiple_of(BLOCK) {
        return Err("registerkey ciphertext not block-aligned".into());
    }
    let pt = aes_cbc_decrypt(ct, &key, iv);
    wipe(&mut key);
    Ok(pkcs7_unpad_strict(&pt, 16)?.to_vec())
}

/// registerkey 请求 content：
/// base64(iv + AES-128-CBC-PKCS7(hex2bin(reverse_hex(device_id))))。
pub fn encrypt_register_key_request(device_id: &str, iv: [u8; 16]) -> Result<String, String> {
    let mut key = base64::engine::general_purpose::STANDARD
        .decode(REGISTER_KEY_REQ_KEY_B64)
        .map_err(|e| e.to_string())?;
    if key.len() != 16 {
        return Err(format!("registerkey req key len {}", key.len()));
    }
    let raw = hex::decode(reverse_hex(device_id)?).map_err(|e| e.to_string())?;
    let padded = pkcs7_pad(&raw, 16);
    let enc = aes_cbc_encrypt(&padded, &key, &iv);
    wipe(&mut key);
    let mut blob = iv.to_vec();
    blob.extend_from_slice(&enc);
    Ok(base64::engine::general_purpose::STANDARD.encode(blob))
}

/// device_id 十进制 -> 32 位 hex 左补零 -> 字节对逆序。
pub fn reverse_hex(device_id: &str) -> Result<String, String> {
    let n: u64 = device_id
        .parse()
        .map_err(|_| format!("device_id is not numeric: {device_id:?}"))?;
    let h = format!("{n:032x}");
    let bytes = h.as_bytes();
    let mut out = Vec::with_capacity(32);
    let mut i = bytes.len();
    while i >= 2 {
        out.push(bytes[i - 2]);
        out.push(bytes[i - 1]);
        i -= 2;
    }
    String::from_utf8(out).map_err(|_| String::from("reverse_hex produced non-UTF8"))
}
