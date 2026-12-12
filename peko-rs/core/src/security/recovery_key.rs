//! ADR-151 D3: an account's recovery key. It is an ed25519 key on the
//! account's device list as a `recovery` entry, shown to the person once,
//! as 52 letters and digits, and kept on no device. Typed on a new
//! computer, it signs the link that adds that computer, when no device of
//! theirs is at hand to show a code.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha256};

use super::device_list::{did_of, Device, DeviceKind};

/// Crockford base32: no I, L, O or U (as join codes).
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// 256 bits, five to a character.
const CHARS: usize = 52;
/// What the list calls it.
const NAME: &str = "Recovery key";

/// Why typed text is not a recovery key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a recovery key: it has 52 letters and digits in groups of four")]
pub struct BadRecoveryKey;

/// A recovery key, in memory only for as long as it is used.
pub struct RecoveryKey {
    key: SigningKey,
}

impl std::fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecoveryKey")
            .field("id", &self.id())
            .finish()
    }
}

impl RecoveryKey {
    /// A fresh random key.
    #[must_use]
    pub fn generate() -> Self {
        Self {
            key: SigningKey::from_bytes(&rand::random::<[u8; 32]>()),
        }
    }

    /// Read what a person typed: any case, with or without spaces and
    /// hyphens, O, I and L read as 0, 1 and 1.
    ///
    /// # Errors
    ///
    /// It is not 52 characters of the alphabet.
    pub fn parse(typed: &str) -> Result<Self, BadRecoveryKey> {
        let mut values = Vec::with_capacity(CHARS);
        for c in typed.chars() {
            let c = match c.to_ascii_uppercase() {
                ' ' | '-' | '\n' | '\t' => continue,
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let at = ALPHABET
                .iter()
                .position(|a| *a as char == c)
                .ok_or(BadRecoveryKey)?;
            values.push(u8::try_from(at).expect("an index into 32 letters"));
        }
        if values.len() != CHARS {
            return Err(BadRecoveryKey);
        }
        let mut bits: u32 = 0;
        let mut held = 0;
        let mut bytes = Vec::with_capacity(33);
        for v in values {
            bits = (bits << 5) | u32::from(v);
            held += 5;
            if held >= 8 {
                held -= 8;
                bytes.push(u8::try_from((bits >> held) & 0xff).expect("a byte"));
            }
        }
        let seed: [u8; 32] = bytes
            .get(..32)
            .and_then(|b| b.try_into().ok())
            .ok_or(BadRecoveryKey)?;
        Ok(Self {
            key: SigningKey::from_bytes(&seed),
        })
    }

    /// How a person writes it down: 13 groups of four.
    #[must_use]
    pub fn text(&self) -> String {
        let mut chars = String::with_capacity(CHARS);
        let mut bits: u32 = 0;
        let mut held = 0;
        for byte in self.key.to_bytes() {
            bits = (bits << 8) | u32::from(byte);
            held += 8;
            while held >= 5 {
                held -= 5;
                chars.push(ALPHABET[((bits >> held) & 31) as usize] as char);
            }
            bits &= (1 << held) - 1;
        }
        if held > 0 {
            chars.push(ALPHABET[((bits << (5 - held)) & 31) as usize] as char);
        }
        chars
            .as_bytes()
            .chunks(4)
            .map(|c| std::str::from_utf8(c).expect("ASCII"))
            .collect::<Vec<_>>()
            .join("-")
    }

    /// Its id on the list (`did:key`).
    #[must_use]
    pub fn id(&self) -> String {
        did_of(&self.key)
    }

    /// The key that signs.
    #[must_use]
    pub fn signing(&self) -> &SigningKey {
        &self.key
    }

    /// The list's entry for it. Nothing is ever sealed to a recovery key;
    /// its agreement key is a digest of its public key, to keep the
    /// entry's shape.
    #[must_use]
    pub fn device(&self) -> Device {
        let public = self.key.verifying_key().to_bytes();
        Device {
            id: self.id(),
            kind: DeviceKind::Recovery,
            name: Some(NAME.to_string()),
            agreement_key: URL_SAFE_NO_PAD.encode(Sha256::digest(public)),
            hub_device_id: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_reads_back_from_what_is_written_down() {
        let key = RecoveryKey::generate();
        let text = key.text();
        assert_eq!(text.len(), 52 + 12, "{text}");
        let again = RecoveryKey::parse(&text.to_lowercase().replace('-', " ")).unwrap();
        assert_eq!(again.id(), key.id());
        // O and I read as 0 and 1.
        let typed = text.replace('0', "O").replace('1', "I");
        assert_eq!(RecoveryKey::parse(&typed).unwrap().id(), key.id());
    }

    #[test]
    fn anything_else_is_not_a_key() {
        assert_eq!(
            RecoveryKey::parse("ABCD-EFGH-JKMN").unwrap_err(),
            BadRecoveryKey
        );
        assert!(RecoveryKey::parse(&"U".repeat(52)).is_err());
    }

    #[test]
    fn its_entry_is_a_recovery_key() {
        let key = RecoveryKey::generate();
        let device = key.device();
        assert_eq!(device.kind, DeviceKind::Recovery);
        assert_eq!(device.id, key.id());
        assert_eq!(
            URL_SAFE_NO_PAD.decode(&device.agreement_key).unwrap().len(),
            32
        );
    }
}
