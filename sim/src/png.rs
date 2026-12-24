//! Tiny PNG writer for offscreen renders.
//!
//! Original implementation written against the PNG specification
//! (ISO/IEC 15948) and the zlib format (RFC 1950) using *stored*
//! (uncompressed) DEFLATE blocks (RFC 1951 §3.2.4). That keeps the
//! simulator free of an image-codec dependency; files are larger than a
//! compressed PNG (~460 KB for 320x480 RGB) but perfectly valid.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use crate::fb::{Framebuffer, HEIGHT, WIDTH};

fn crc32(bytes: &[u8]) -> u32 {
    // CRC-32/ISO-HDLC as used by PNG, table generated on the fly.
    let mut table = [0u32; 256];
    for (i, entry) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *entry = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode the framebuffer as an 8-bit RGB PNG.
pub fn encode(fb: &Framebuffer) -> Vec<u8> {
    // Raw scanlines: filter byte 0 (None) + RGB triplets per row.
    let mut raw = Vec::with_capacity(HEIGHT * (1 + WIDTH * 3));
    for y in 0..HEIGHT {
        raw.push(0u8);
        for x in 0..WIDTH {
            let p = fb.pixels[y * WIDTH + x];
            raw.push((p >> 16) as u8);
            raw.push((p >> 8) as u8);
            raw.push(p as u8);
        }
    }

    // zlib stream: header 0x78 0x01 (no/low compression), stored blocks
    // of at most 65535 bytes, Adler-32 trailer.
    let mut idat = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 6);
    idat.extend_from_slice(&[0x78, 0x01]);
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(block) = chunks.next() {
        let last = chunks.peek().is_none();
        idat.push(if last { 0x01 } else { 0x00 }); // BFINAL + BTYPE=00, byte-aligned
        let len = block.len() as u16;
        idat.extend_from_slice(&len.to_le_bytes());
        idat.extend_from_slice(&(!len).to_le_bytes());
        idat.extend_from_slice(block);
    }
    idat.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(idat.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(WIDTH as u32).to_be_bytes());
    ihdr.extend_from_slice(&(HEIGHT as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB, deflate, adaptive, no interlace
    write_chunk(&mut png, b"IHDR", &ihdr);
    write_chunk(&mut png, b"IDAT", &idat);
    write_chunk(&mut png, b"IEND", &[]);
    png
}

pub fn save(fb: &Framebuffer, path: &Path) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(&encode(fb))
}
