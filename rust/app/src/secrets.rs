use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};

use crate::error::Result;

pub(crate) fn encrypt(key: &[u8; 32], owner: &str, token: &str) -> Result<String> {
    let cipher = Aes256Gcm::new(key.into());
    let mut nonce = [0_u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let body = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: token.as_bytes(),
                aad: owner.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("encrypting stored secret"))?;
    Ok(URL_SAFE_NO_PAD.encode([nonce.as_slice(), &body].concat()))
}

pub(crate) fn decrypt(key: &[u8; 32], owner: &str, credential: &str) -> Result<String> {
    let body = URL_SAFE_NO_PAD.decode(credential)?;
    let (nonce, ciphertext) = body
        .split_at_checked(12)
        .ok_or_else(|| anyhow::anyhow!("missing stored-secret nonce"))?;
    let cipher = Aes256Gcm::new(key.into());
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: owner.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("invalid stored secret"))?;
    Ok(String::from_utf8(plaintext)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciphertexts_are_bound_to_the_local_context() -> anyhow::Result<()> {
        let key = [56_u8; 32];
        let token = "a credential that should never be returned";
        let encrypted = encrypt(&key, "account-one", token)
            .map_err(|_| anyhow::anyhow!("encryption failed"))?;
        let raw = URL_SAFE_NO_PAD.decode(encrypted)?;
        let (nonce, data) = raw.split_at(12);
        let cipher = Aes256Gcm::new((&key).into());
        assert!(
            cipher
                .decrypt(
                    Nonce::from_slice(nonce),
                    Payload {
                        msg: data,
                        aad: b"account-two"
                    }
                )
                .is_err()
        );
        let roundtrip = cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: data,
                    aad: b"account-one",
                },
            )
            .map_err(|_| anyhow::anyhow!("decryption failed"))?;
        assert_eq!(roundtrip, token.as_bytes());
        Ok(())
    }
}
