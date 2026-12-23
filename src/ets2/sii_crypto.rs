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

pub struct DecryptedSii {
    pub text: String,
    #[allow(dead_code)]
    pub was_encrypted: bool,
}

pub fn decrypt_sii_bytes(buf: &[u8]) -> Result<DecryptedSii, String> {
    if buf.len() < 8 {
        return Err("Invalid SII file: buffer too small.".into());
    }

    if &buf[0..4] == b"ScsC" {
        if buf.len() < 56 {
            return Err("Invalid ScsC SII file: truncated header.".into());
        }
        let iv = &buf[36..52];
        let mut ciphertext = buf[56..].to_vec();

        let decrypted = Aes256CbcDec::new(&SCS_AES_KEY.into(), iv.into())
            .decrypt_padded_mut::<Pkcs7>(&mut ciphertext)
            .map_err(|e| format!("AES-256-CBC decryption failed: {e}"))?;

        let mut decoder = ZlibDecoder::new(decrypted);
        let mut inflated = Vec::new();
        decoder
            .read_to_end(&mut inflated)
            .map_err(|e| format!("Zlib decompression failed: {e}"))?;

        if inflated.len() >= 4 && &inflated[0..4] == b"BSII" {
            return Err(
                "This profile.sii uses binary BSII encoding, which cannot be safely edited as text. Set g_save_format 2 or 0 in config.cfg."
                    .into(),
            );
        }

        let text = String::from_utf8(inflated).map_err(|e| format!("Invalid UTF-8 in SII: {e}"))?;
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

    let text = String::from_utf8(buf.to_vec())
        .map_err(|e| format!("Unsupported or non-UTF-8 SII file: {e}"))?;
    if text.trim_start().starts_with("SiiNunit") {
        return Ok(DecryptedSii {
            text,
            was_encrypted: false,
        });
    }

    Err("Unsupported SII file format.".into())
}

#[cfg(test)]
pub fn encrypt_scsc_for_test(plaintext: &str) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(plaintext.as_bytes()).unwrap();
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
    header[52..56].copy_from_slice(&(plaintext.len() as u32).to_le_bytes());

    let mut out = header;
    out.extend_from_slice(&encrypted);
    out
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
}
