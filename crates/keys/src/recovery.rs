//! The recovery phrase: 24 BIP-39 words over 256 bits of entropy, shown once
//! when a team is founded. The phrase is the seed of a device on the list
//! that every epoch's key is sealed to, so it alone can admit a new device
//! after every device is lost. Without it, nothing can.

use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

use crate::device::DeviceKeys;
use crate::{KeyError, fail, random};

/// A new phrase and the recovery keys it gives.
pub fn new_phrase() -> (Zeroizing<String>, DeviceKeys) {
    let entropy = Zeroizing::new(random::<32>());
    let mnemonic = Mnemonic::from_entropy_in(Language::English, entropy.as_ref())
        .expect("32 bytes is a valid BIP-39 entropy length");
    let phrase = Zeroizing::new(mnemonic.to_string());
    (phrase, DeviceKeys::from_seed(&entropy))
}

/// The recovery keys a phrase gives. Case and spacing do not matter; a word
/// out of the list or a bad checksum is refused.
pub fn from_phrase(phrase: &str) -> Result<DeviceKeys, KeyError> {
    let words = phrase
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    let mnemonic = Mnemonic::parse_in_normalized(Language::English, &words)
        .map_err(|_| fail("that is not a recovery phrase"))?;
    let entropy = Zeroizing::new(mnemonic.to_entropy());
    let seed: [u8; 32] = entropy
        .as_slice()
        .try_into()
        .map_err(|_| fail("a recovery phrase has 24 words"))?;
    Ok(DeviceKeys::from_seed(&seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phrase_restores_the_same_keys() {
        let (phrase, keys) = new_phrase();
        assert_eq!(phrase.split_whitespace().count(), 24);
        assert_eq!(from_phrase(&phrase).unwrap().id(), keys.id());
        assert_eq!(
            from_phrase(&phrase.to_uppercase().replace(' ', "  "))
                .unwrap()
                .id(),
            keys.id()
        );
    }

    #[test]
    fn a_wrong_word_is_refused_not_turned_into_other_keys() {
        // A fixed phrase, so the test does not depend on chance: a changed
        // word passes BIP-39's 8-bit checksum about 1 time in 256.
        let phrase = Mnemonic::from_entropy_in(Language::English, &[1u8; 32])
            .unwrap()
            .to_string();
        assert!(from_phrase(&phrase).is_ok());
        let mut words: Vec<&str> = phrase.split_whitespace().collect();
        words[3] = if words[3] == "abandon" {
            "ability"
        } else {
            "abandon"
        };
        assert!(
            from_phrase(&words.join(" ")).is_err(),
            "the checksum catches it"
        );
        assert!(from_phrase("not a phrase at all").is_err());
    }
}
