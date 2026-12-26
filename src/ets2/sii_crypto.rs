use aes::Aes256;
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use flate2::read::ZlibDecoder;
use std::io::Read;

#[cfg(test)]
use cbc::cipher::BlockEncryptMut;
#[cfg(test)]
use flate2::write::ZlibEncoder;
#[cfg(test)]
use flate2::Compression;
#[cfg(test)]
use std::io::Write;

type Aes256CbcDec = cbc::Decryptor<Aes256>;
#[cfg(test)]
type Aes256CbcEnc = cbc::Encryptor<Aes256>;

const SCS_AES_KEY: [u8; 32] = [
    0x2a, 0x5f, 0xcb, 0x17, 0x91, 0xd2, 0x2f, 0xb6, 0x02, 0x45, 0xb3, 0xd8, 0x36, 0x9e, 0xd0, 0xb2,
    0xc2, 0x73, 0x71, 0x56, 0x3f, 0xbf, 0x1f, 0x3c, 0x9e, 0xdf, 0x6b, 0x11, 0x82, 0x5a, 0x5d, 0x0a,
];

const MAX_SII_INFLATED_BYTES: u64 = 32 * 1024 * 1024;

pub struct DecryptedSii {
    pub text: String,
    #[allow(dead_code)]
    pub was_encrypted: bool,
}

/// Decrypts an SCS `ScsC` container (`magic[4] + hmac_sha256[32] + iv[16] + declared_size[4] + aes256_cbc_ciphertext`).
///
/// Note on HMAC bytes `4..36`: SCS Software computes that tag with a separate proprietary HMAC key
/// (distinct from the public AES-256 key `SCS_AES_KEY`). Integrity is enforced here via 16-byte
/// ciphertext alignment, AES-256-CBC/PKCS7 padding validation, zlib Adler-32 checksum verification,
/// non-zero `declared_size` exact/prefix matching, and `SiiNunit`/`BSII` structural validation;
/// profile cloning additionally guards every copied file with full SHA-256 source/staging manifests.
fn decrypt_scsc_to_zlib_buf(buf: &[u8]) -> Result<(Vec<u8>, u32), String> {
    if buf.len() < 72 || &buf[0..4] != b"ScsC" || !(buf.len() - 56).is_multiple_of(16) {
        return Err("Invalid ScsC SII file: truncated or misaligned header/ciphertext.".into());
    }
    let iv = &buf[36..52];
    let declared_size = u32::from_le_bytes([buf[52], buf[53], buf[54], buf[55]]);
    if declared_size == 0 {
        return Err("Invalid ScsC SII file: declared uncompressed size is 0.".into());
    }
    let mut ciphertext = buf[56..].to_vec();

    let decrypted = Aes256CbcDec::new(&SCS_AES_KEY.into(), iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut ciphertext)
        .map_err(|e| format!("AES-256-CBC decryption failed: {e}"))?;
    Ok((decrypted.to_vec(), declared_size))
}

pub fn decrypt_scsc_raw_payload_with_limit(
    buf: &[u8],
    max_inflated_bytes: u64,
) -> Result<Vec<u8>, String> {
    let (decrypted, declared_size) = decrypt_scsc_to_zlib_buf(buf)?;
    if declared_size as u64 > max_inflated_bytes {
        return Err(format!(
            "Decrypted SII payload declared size ({declared_size} bytes) exceeds {max_inflated_bytes}-byte safety limit."
        ));
    }
    let mut decoder = ZlibDecoder::new(decrypted.as_slice()).take(max_inflated_bytes + 1);
    let mut inflated = Vec::new();
    decoder
        .read_to_end(&mut inflated)
        .map_err(|e| format!("Zlib decompression failed: {e}"))?;
    if inflated.len() as u64 > max_inflated_bytes {
        return Err(format!(
            "Decrypted SII payload exceeds {max_inflated_bytes}-byte safety limit."
        ));
    }
    if inflated.len() as u32 != declared_size {
        return Err(format!(
            "Decrypted ScsC payload size mismatch (header declared {declared_size} bytes, inflated {} bytes).",
            inflated.len()
        ));
    }
    Ok(inflated)
}

#[cfg(test)]
pub fn decrypt_scsc_raw_payload(buf: &[u8]) -> Result<Vec<u8>, String> {
    decrypt_scsc_raw_payload_with_limit(buf, MAX_SII_INFLATED_BYTES)
}

/// Decrypts an `ScsC` file and inflates only up to `max_preview_bytes` so huge valid BSII
/// game saves (>32 MiB uncompressed) can be validated safely without hitting the text-edit cap.
/// Returns `(preview_bytes, declared_uncompressed_size, reached_eof)`.
pub fn decrypt_scsc_header_preview(
    buf: &[u8],
    max_preview_bytes: usize,
) -> Result<(Vec<u8>, u32, bool), String> {
    let cap = max_preview_bytes.max(64);
    let (decrypted, declared_size) = decrypt_scsc_to_zlib_buf(buf)?;
    let mut decoder = ZlibDecoder::new(decrypted.as_slice()).take((cap as u64) + 1);
    let mut preview = Vec::new();
    decoder
        .read_to_end(&mut preview)
        .map_err(|e| format!("Zlib decompression failed: {e}"))?;
    if preview.is_empty() {
        return Err("Decrypted ScsC payload is empty.".into());
    }
    let reached_eof = preview.len() <= cap;
    if reached_eof {
        if preview.len() as u32 != declared_size {
            return Err(format!(
                "Decrypted ScsC payload size mismatch (header declared {declared_size} bytes, inflated {} bytes).",
                preview.len()
            ));
        }
    } else {
        // Check observed length BEFORE truncating to `cap` so a 4097-byte payload with
        // declared_size == 4096 is caught immediately instead of slipping past the boundary.
        if (declared_size as usize) < preview.len() {
            return Err(format!(
                "Decrypted ScsC header declared size ({declared_size}) is smaller than observed inflated bytes ({}).",
                preview.len()
            ));
        }
        preview.truncate(cap);
    }
    Ok((preview, declared_size, reached_eof))
}

pub fn decrypt_sii_bytes_with_limit(
    buf: &[u8],
    max_inflated_bytes: u64,
) -> Result<DecryptedSii, String> {
    if buf.len() < 8 {
        return Err("Invalid SII file: buffer too small.".into());
    }

    if &buf[0..4] == b"ScsC" {
        let inflated = decrypt_scsc_raw_payload_with_limit(buf, max_inflated_bytes)?;

        if inflated.len() >= 4 && &inflated[0..4] == b"BSII" {
            return Err(
                "This profile.sii uses binary BSII encoding, which cannot be safely edited as text. Set g_save_format 2 or 0 in config.cfg."
                    .into(),
            );
        }

        let mut text =
            String::from_utf8(inflated).map_err(|e| format!("Invalid UTF-8 in SII: {e}"))?;
        if text.starts_with('\u{FEFF}') {
            text.drain(..'\u{FEFF}'.len_utf8());
        }
        if !text.trim_start().starts_with("SiiNunit") {
            return Err("Decrypted ScsC payload is not a valid SiiNunit file.".into());
        }
        return Ok(DecryptedSii {
            text,
            was_encrypted: true,
        });
    }

    if &buf[0..4] == b"BSII" {
        return Err("Binary BSII SII files are not supported for direct text editing.".into());
    }
    if buf.len() as u64 > max_inflated_bytes {
        return Err(format!(
            "SII file exceeds {max_inflated_bytes}-byte safety limit."
        ));
    }

    let slice = buf.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(buf);
    let text = String::from_utf8(slice.to_vec())
        .map_err(|e| format!("Unsupported or non-UTF-8 SII file: {e}"))?;
    if text.trim_start().starts_with("SiiNunit") {
        return Ok(DecryptedSii {
            text,
            was_encrypted: false,
        });
    }

    Err("Unsupported SII file format.".into())
}

pub fn decrypt_sii_bytes(buf: &[u8]) -> Result<DecryptedSii, String> {
    decrypt_sii_bytes_with_limit(buf, MAX_SII_INFLATED_BYTES)
}

#[cfg(test)]
pub fn encrypt_scsc_bytes_for_test(payload: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(payload).unwrap();
    let compressed = encoder.finish().unwrap();

    let iv = [0x11u8; 16];
    let mut buf = compressed.clone();
    let pad_len = 16 - (buf.len() % 16);
    buf.resize(compressed.len() + pad_len, 0);

    let encrypted = Aes256CbcEnc::new(&SCS_AES_KEY.into(), &iv.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, compressed.len())
        .unwrap()
        .to_vec();

    let mut header = vec![0u8; 56];
    header[0..4].copy_from_slice(b"ScsC");
    header[36..52].copy_from_slice(&iv);
    header[52..56].copy_from_slice(&(payload.len() as u32).to_le_bytes());

    let mut out = header;
    out.extend_from_slice(&encrypted);
    out
}

#[cfg(test)]
pub fn encrypt_scsc_for_test(plaintext: &str) -> Vec<u8> {
    encrypt_scsc_bytes_for_test(plaintext.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_scsc_encryption() {
        let sample = "SiiNunit\n{\nuser_profile : _nameless.1 {\n active_mods: 0\n}\n}\n";
        let enc = encrypt_scsc_for_test(sample);
        assert_eq!(&enc[0..4], b"ScsC");
        let dec = decrypt_sii_bytes(&enc).unwrap();
        assert!(dec.was_encrypted);
        assert_eq!(dec.text, sample);
    }

    #[test]
    fn strips_utf8_bom_and_caps_zlib_bomb() {
        let with_bom = "\u{FEFF}SiiNunit\n{\nuser_profile : _nameless.1 {\n active_mods: 0\n}\n}\n";
        let plain_dec = decrypt_sii_bytes(with_bom.as_bytes()).unwrap();
        assert!(plain_dec.text.starts_with("SiiNunit"));

        let enc_bom = encrypt_scsc_for_test(with_bom);
        let enc_dec = decrypt_sii_bytes(&enc_bom).unwrap();
        assert!(enc_dec.text.starts_with("SiiNunit"));

        // Decompression bomb (> 32 MiB) must be rejected
        let huge =
            "SiiNunit { ".to_string() + &" ".repeat((MAX_SII_INFLATED_BYTES as usize) + 1024) + "}";
        let enc_bomb = encrypt_scsc_for_test(&huge);
        assert!(decrypt_sii_bytes(&enc_bomb).is_err());
    }

    #[test]
    fn header_preview_handles_large_bsii_over_32mib_and_checks_declared_size() {
        // 34 MiB BSII payload compresses small, exceeds 32 MiB text cap, yet header preview succeeds
        let mut big_bsii = vec![0x33u8; 34 * 1024 * 1024];
        big_bsii[0..4].copy_from_slice(b"BSII");
        big_bsii[4..8].copy_from_slice(&2u32.to_le_bytes());
        let enc = encrypt_scsc_bytes_for_test(&big_bsii);
        assert!(decrypt_scsc_raw_payload(&enc).is_err());
        let (preview, decl, eof) = decrypt_scsc_header_preview(&enc, 4096).unwrap();
        assert_eq!(preview.len(), 4096);
        assert_eq!(&preview[0..4], b"BSII");
        assert_eq!(decl as usize, big_bsii.len());
        assert!(!eof);

        // Tampering declared_size in header[52..56] must fail both raw decrypt and header preview
        let sample = "SiiNunit\n{\nuser_profile : _nameless.1 {\n active_mods: 0\n}\n}\n";
        let mut bad = encrypt_scsc_for_test(sample);
        bad[52..56].copy_from_slice(&(sample.len() as u32 + 99).to_le_bytes());
        assert!(decrypt_scsc_raw_payload(&bad).is_err());
        assert!(decrypt_scsc_header_preview(&bad, 4096).is_err());

        // Zero declared size must also fail
        let mut zero_decl = encrypt_scsc_for_test(sample);
        zero_decl[52..56].copy_from_slice(&0u32.to_le_bytes());
        assert!(decrypt_scsc_raw_payload(&zero_decl).is_err());
        assert!(decrypt_scsc_header_preview(&zero_decl, 4096).is_err());

        // Exact 1-byte boundary: 4097-byte payload with declared_size == 4096 MUST fail preview check
        let mut boundary_bsii = vec![0x55u8; 4097];
        boundary_bsii[0..4].copy_from_slice(b"BSII");
        boundary_bsii[4..8].copy_from_slice(&2u32.to_le_bytes());
        let mut bad_boundary = encrypt_scsc_bytes_for_test(&boundary_bsii);
        bad_boundary[52..56].copy_from_slice(&4096u32.to_le_bytes());
        assert!(
            decrypt_scsc_header_preview(&bad_boundary, 4096).is_err(),
            "4097-byte inflated stream claiming declared_size=4096 must be rejected"
        );
    }

    #[test]
    fn enforces_caller_specific_inflated_limit_before_full_decompression() {
        let custom_limit: u64 = 4 * 1024 * 1024;
        // 5 MiB compressible SiiNunit payload: small on disk (< 64 KiB), > 4 MiB inflated, < 32 MiB global limit.
        let five_mib = "SiiNunit\n{\n".to_string() + &" ".repeat(5 * 1024 * 1024) + "\n}\n";
        let enc = encrypt_scsc_for_test(&five_mib);
        assert!(enc.len() < 64 * 1024);

        // Caller-bounded 4 MiB API rejects early on declared_size
        let err_declared = decrypt_sii_bytes_with_limit(&enc, custom_limit)
            .err()
            .expect("5 MiB ScsC must be rejected under 4 MiB limit");
        assert!(
            err_declared.contains("declared size"),
            "Expected early declared-size rejection, got: {err_declared}"
        );

        // Even if header declared_size is forged below limit, bounded .take(limit + 1) rejects during inflation
        let mut forged = enc.clone();
        forged[52..56].copy_from_slice(&1024u32.to_le_bytes());
        let err_forged = decrypt_sii_bytes_with_limit(&forged, custom_limit)
            .err()
            .expect("Forged small declared_size over 4 MiB stream must be rejected");
        assert!(
            err_forged.contains("safety limit"),
            "Expected bounded inflation rejection, got: {err_forged}"
        );

        // Default 32 MiB API still accepts the valid 5 MiB payload
        assert!(decrypt_sii_bytes(&enc).is_ok());
    }
}
