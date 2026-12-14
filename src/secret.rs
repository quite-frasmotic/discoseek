//! Passwords and tokens, encrypted with XChaCha20-Poly1305 when the settings are saved. The key is
//! `ENCRYPTION_KEY` (64 hex characters) when it is set, or else one generated once and kept in `data/secret.key`.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, bail};
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::app::DATA_DIR;

const KEY_FILE: &str = "secret.key";
const KEY_VARIABLE: &str = "ENCRYPTION_KEY";
/// Marks an encrypted value: older settings kept secrets as typed
const ENCRYPTED_PREFIX: &str = "enc1:";
const KEY_LENGTH: usize = 32;
const NONCE_LENGTH: usize = 24;

static CIPHER: OnceLock<XChaCha20Poly1305> = OnceLock::new();

/// A password or token: kept in memory as typed, and saved encrypted
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

/// Loads the key, or creates it; secrets cannot be saved or read before
pub fn init() -> anyhow::Result<()> {
    let key = match std::env::var(KEY_VARIABLE).ok().filter(|key| !key.is_empty()) {
        Some(key) => decode_key(&key).with_context(|| format!("{KEY_VARIABLE} must be 64 hex characters"))?,
        None => stored_key(&Path::new(DATA_DIR).join(KEY_FILE))?,
    };
    let _ = CIPHER.set(XChaCha20Poly1305::new(&key));
    Ok(())
}

fn stored_key(path: &Path) -> anyhow::Result<Key> {
    if let Ok(text) = std::fs::read_to_string(path) {
        return decode_key(text.trim()).with_context(|| format!("{} is not a valid key", path.display()));
    }
    let key = XChaCha20Poly1305::generate_key(&mut OsRng);
    std::fs::create_dir_all(DATA_DIR)?;
    let mut file = owner_only_file(path).with_context(|| format!("creating {} failed", path.display()))?;
    file.write_all(hex(&key).as_bytes())?;
    tracing::info!("generated the encryption key of saved passwords in {}", path.display());
    Ok(key)
}

#[cfg(unix)]
fn owner_only_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
fn owner_only_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)
}

fn decode_key(text: &str) -> anyhow::Result<Key> {
    let bytes = unhex(text)?;
    if bytes.len() != KEY_LENGTH {
        bail!("the key has {} bytes instead of {KEY_LENGTH}", bytes.len());
    }
    Ok(*Key::from_slice(&bytes))
}

fn encrypt(cipher: &XChaCha20Poly1305, value: &str) -> anyhow::Result<String> {
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let sealed = cipher.encrypt(&nonce, value.as_bytes()).map_err(|_| anyhow::anyhow!("encryption failed"))?;
    Ok(format!("{ENCRYPTED_PREFIX}{}{}", hex(&nonce), hex(&sealed)))
}

fn decrypt(cipher: &XChaCha20Poly1305, encoded: &str) -> anyhow::Result<String> {
    let bytes = unhex(encoded)?;
    if bytes.len() < NONCE_LENGTH {
        bail!("the value is too short");
    }
    let (nonce, sealed) = bytes.split_at(NONCE_LENGTH);
    let opened = cipher.decrypt(XNonce::from_slice(nonce), sealed);
    let opened = opened.map_err(|_| anyhow::anyhow!("it was encrypted with another key"))?;
    Ok(String::from_utf8(opened)?)
}

fn cipher() -> anyhow::Result<&'static XChaCha20Poly1305> {
    CIPHER.get().context("the encryption key is not loaded")
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let encrypted = cipher().and_then(|cipher| encrypt(cipher, &self.0));
        serializer.serialize_str(&encrypted.map_err(serde::ser::Error::custom)?)
    }
}

/// A secret that cannot be decrypted is read as empty (it has to be entered again) rather than failing
/// the whole settings file
impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let saved = String::deserialize(deserializer)?;
        let Some(encoded) = saved.strip_prefix(ENCRYPTED_PREFIX) else { return Ok(Self(saved)) };
        let opened = cipher().and_then(|cipher| decrypt(cipher, encoded));
        Ok(Self(opened.unwrap_or_else(|error| {
            tracing::error!("a saved password or token cannot be read ({error:#}); it has to be entered again");
            String::new()
        })))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn unhex(text: &str) -> anyhow::Result<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        bail!("not hex");
    }
    (0..text.len()).step_by(2).map(|i| Ok(u8::from_str_radix(&text[i..i + 2], 16)?)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cipher() -> &'static XChaCha20Poly1305 {
        CIPHER.get_or_init(|| XChaCha20Poly1305::new(&Key::from([7; KEY_LENGTH])))
    }

    #[test]
    fn saves_secrets_encrypted() {
        test_cipher();
        let saved = serde_json::to_string(&Secret::new("hunter2".into())).unwrap();
        assert!(saved.starts_with(&format!("\"{ENCRYPTED_PREFIX}")) && !saved.contains("hunter2"));
        assert_eq!(serde_json::from_str::<Secret>(&saved).unwrap().expose(), "hunter2");
    }

    #[test]
    fn reads_secrets_saved_as_typed_and_forgets_unreadable_ones() {
        test_cipher();
        assert_eq!(serde_json::from_str::<Secret>("\"hunter2\"").unwrap().expose(), "hunter2");
        let other = encrypt(&XChaCha20Poly1305::new(&Key::from([8; KEY_LENGTH])), "hunter2").unwrap();
        assert_eq!(serde_json::from_str::<Secret>(&format!("\"{other}\"")).unwrap().expose(), "");
    }
}
