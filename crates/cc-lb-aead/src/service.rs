use chacha20poly1305::aead::{Aead, AeadInOut, Generate, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use zeroize::Zeroize;

use crate::error::{AeadError, AeadResult};

const MASTER_KEY_LEN: usize = 32;

#[derive(Clone)]
pub struct AeadService {
    cipher: ChaCha20Poly1305,
}

impl AeadService {
    pub const NONCE_LEN: usize = 12;
    pub const TAG_LEN: usize = 16;

    pub fn from_master_key(mut master_key: [u8; MASTER_KEY_LEN]) -> Self {
        let cipher = ChaCha20Poly1305::new(<&Key>::from(&master_key));
        master_key.zeroize();
        Self { cipher }
    }

    pub fn encrypt(&self, plaintext: &[u8], aad: &[u8]) -> AeadResult<Vec<u8>> {
        let nonce = Nonce::generate();
        let payload = Payload {
            msg: plaintext,
            aad,
        };
        let ciphertext = self
            .cipher
            .encrypt(&nonce, payload)
            .map_err(|_| AeadError::EncryptionFailed)?;

        let mut blob = Vec::with_capacity(Self::NONCE_LEN + ciphertext.len());
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ciphertext);
        Ok(blob)
    }

    /// Encrypts the bytes after the reserved nonce slot and appends the tag
    /// without reallocating. The caller must reserve space for both.
    ///
    /// Bytes before `nonce_offset` are untouched and aren't authenticated unless
    /// represented in `aad`.
    pub fn encrypt_in_place(
        &self,
        blob: &mut Vec<u8>,
        nonce_offset: usize,
        aad: &[u8],
    ) -> AeadResult<()> {
        if blob.capacity() - blob.len() < Self::TAG_LEN {
            return Err(AeadError::EncryptionFailed);
        }
        let (nonce_slot, plaintext) = blob
            .get_mut(nonce_offset..)
            .and_then(|frame| frame.split_at_mut_checked(Self::NONCE_LEN))
            .ok_or(AeadError::EncryptionFailed)?;
        let nonce = Nonce::try_generate().map_err(|_| AeadError::EncryptionFailed)?;
        let tag = self
            .cipher
            .encrypt_inout_detached(&nonce, aad, plaintext.into())
            .map_err(|_| AeadError::EncryptionFailed)?;

        nonce_slot.copy_from_slice(&nonce);
        blob.extend_from_slice(&tag);
        Ok(())
    }

    pub fn decrypt(&self, blob: &[u8], aad: &[u8]) -> AeadResult<Vec<u8>> {
        if blob.len() < Self::NONCE_LEN {
            return Err(AeadError::CiphertextTooShort);
        }

        let (nonce_bytes, ciphertext) = blob.split_at(Self::NONCE_LEN);
        let nonce = <&Nonce>::try_from(nonce_bytes).map_err(|_| AeadError::CiphertextTooShort)?;
        let payload = Payload {
            msg: ciphertext,
            aad,
        };

        self.cipher
            .decrypt(nonce, payload)
            .map_err(|_| AeadError::DecryptionFailed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE_LEN: usize = AeadService::NONCE_LEN;

    #[test]
    fn roundtrip_encrypts_and_decrypts_with_aad() {
        let service = AeadService::from_master_key([7; MASTER_KEY_LEN]);
        let plaintext = b"access-secret-token";
        let aad = b"alice";

        let blob = service.encrypt(plaintext, aad).expect("encrypts");

        assert!(blob.len() > NONCE_LEN);
        assert_eq!(service.decrypt(&blob, aad).expect("decrypts"), plaintext);
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let service = AeadService::from_master_key([9; MASTER_KEY_LEN]);
        let mut blob = service
            .encrypt(b"refresh-secret-token", b"alice")
            .expect("encrypts");
        let last = blob.last_mut().expect("nonce plus tag exists");
        *last ^= 0x01;

        assert_eq!(
            service.decrypt(&blob, b"alice"),
            Err(AeadError::DecryptionFailed)
        );
    }

    #[test]
    fn wrong_aad_is_rejected() {
        let service = AeadService::from_master_key([11; MASTER_KEY_LEN]);
        let blob = service
            .encrypt(b"bound-to-alice", b"alice")
            .expect("encrypts");

        assert_eq!(
            service.decrypt(&blob, b"bob"),
            Err(AeadError::DecryptionFailed)
        );
    }

    #[test]
    fn short_blob_is_rejected_before_decryption() {
        let service = AeadService::from_master_key([13; MASTER_KEY_LEN]);

        for len in 0..NONCE_LEN {
            assert_eq!(
                service.decrypt(&vec![0_u8; len], b"alice"),
                Err(AeadError::CiphertextTooShort)
            );
        }
    }

    #[test]
    fn ciphertext_does_not_contain_plaintext_marker() {
        let service = AeadService::from_master_key([15; MASTER_KEY_LEN]);
        let plaintext = b"plain-secret-marker-that-must-not-appear";
        let blob = service.encrypt(plaintext, b"alice").expect("encrypts");

        assert!(!contains_bytes(&blob, plaintext));
    }

    #[test]
    fn decrypts_current_nonce_ciphertext_format() {
        let master_key = [17; MASTER_KEY_LEN];
        let service = AeadService::from_master_key(master_key);
        let plaintext = b"legacy-oauth-json";
        let aad = b"alice";

        let blob = encrypt_like_current_format(master_key, plaintext, aad);

        assert_eq!(&blob[..NONCE_LEN], &[23; NONCE_LEN]);
        assert_eq!(service.decrypt(&blob, aad).expect("decrypts"), plaintext);
    }

    #[test]
    fn encrypts_blob_readable_by_current_format() {
        let master_key = [19; MASTER_KEY_LEN];
        let service = AeadService::from_master_key(master_key);
        let plaintext = b"new-service-oauth-json";
        let aad = b"alice";

        let blob = service.encrypt(plaintext, aad).expect("encrypts");

        assert_eq!(
            decrypt_like_current_format(master_key, &blob, aad),
            plaintext
        );
    }

    #[test]
    fn in_place_ciphertext_preserves_prefix_and_is_readable_by_previous_format() {
        let master_key = [21; MASTER_KEY_LEN];
        let service = AeadService::from_master_key(master_key);
        let prefix = b"application header";
        let aad = b"alice";

        for plaintext in [b"".as_slice(), b"byte-exact \x00\xff"] {
            let len = prefix.len() + NONCE_LEN + plaintext.len();
            let mut blob = Vec::with_capacity(len + AeadService::TAG_LEN);
            blob.extend_from_slice(prefix);
            blob.resize(prefix.len() + NONCE_LEN, 0);
            blob.extend_from_slice(plaintext);
            let allocation = blob.as_ptr();

            service
                .encrypt_in_place(&mut blob, prefix.len(), aad)
                .expect("encrypts in place");
            assert_eq!(blob.as_ptr(), allocation);
            assert_eq!(blob.len(), len + AeadService::TAG_LEN);
            assert_eq!(&blob[..prefix.len()], prefix);
            assert_eq!(
                decrypt_like_current_format(master_key, &blob[prefix.len()..], aad),
                plaintext
            );
        }
    }

    #[test]
    fn in_place_encryption_rejects_missing_nonce_slot_or_tag_capacity() {
        let service = AeadService::from_master_key([22; MASTER_KEY_LEN]);
        let mut short_slot = Vec::with_capacity(NONCE_LEN + AeadService::TAG_LEN);
        short_slot.resize(NONCE_LEN - 1, 42);
        for offset in [0, usize::MAX] {
            assert_eq!(
                service.encrypt_in_place(&mut short_slot, offset, b"alice"),
                Err(AeadError::EncryptionFailed)
            );
            assert_eq!(short_slot, [42; NONCE_LEN - 1]);
        }

        let mut no_tag_space = Vec::with_capacity(NONCE_LEN);
        no_tag_space.resize(no_tag_space.capacity(), 42);
        let original_len = no_tag_space.len();
        assert_eq!(
            service.encrypt_in_place(&mut no_tag_space, 0, b"alice"),
            Err(AeadError::EncryptionFailed)
        );
        assert_eq!(no_tag_space.len(), original_len);
        assert!(no_tag_space.iter().all(|&byte| byte == 42));
    }

    fn encrypt_like_current_format(
        master_key: [u8; MASTER_KEY_LEN],
        plaintext: &[u8],
        aad: &[u8],
    ) -> Vec<u8> {
        let cipher = ChaCha20Poly1305::new(<&Key>::from(&master_key));
        let nonce = <&Nonce>::from(&[23; NONCE_LEN]);
        let ciphertext = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .expect("current format encrypts");

        let mut blob = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        blob.extend_from_slice(nonce.as_slice());
        blob.extend_from_slice(&ciphertext);
        blob
    }

    fn decrypt_like_current_format(
        master_key: [u8; MASTER_KEY_LEN],
        blob: &[u8],
        aad: &[u8],
    ) -> Vec<u8> {
        let (nonce_bytes, ciphertext) = blob.split_at(NONCE_LEN);
        let cipher = ChaCha20Poly1305::new(<&Key>::from(&master_key));
        cipher
            .decrypt(
                <&Nonce>::try_from(nonce_bytes).expect("blob carries a 12-byte nonce prefix"),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .expect("current format decrypts")
    }

    fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }
}
