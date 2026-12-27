//! The private half of a Letter key never leaves the device unencrypted. Letter
//! items use the same versioned items keys as history, including on devices
//! that obtained those keys by approval or opened a header with the phrase.

use rchat_crypto::{hpke, kem::DecapsulationKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::content::{item_key, open_item, seal_item};
use super::core::{Core, Done, Fail, kem_pub_of, signed_by};
use super::host::Host;
use crate::{codec, profile::KEY_SUITE};

#[derive(Clone, Serialize, Deserialize)]
pub struct LetterItem {
    pub public: String,
    pub version: u32,
    pub data: String,
}

fn item_name(public: &[u8]) -> String {
    codec::b64u(&Sha256::digest(public))
}

impl<H: Host> Core<H> {
    /// Make a fresh KEM key and back it up before publishing the public half.
    pub async fn new_letter_key(&self) -> Done<LetterItem> {
        let (row, sealing, _, _) = self.held_key().await?;
        let (_, keys) = self
            .items_keys(&row, sealing)
            .await?
            .ok_or(Fail::NoIdentity)?;
        let (version, newest) = keys.first().ok_or(Fail::NoIdentity)?;
        let mut seed = Zeroizing::new([0; 32]);
        let mut nonce = [0; 12];
        self.host().random(&mut seed[..]);
        self.host().random(&mut nonce);
        let public = kem_pub_of(&seed);
        let key = Zeroizing::new(
            item_key(
                newest,
                &row.username,
                "letter",
                &item_name(&public),
                *version,
            )
            .ok_or(Fail::Invalid)?,
        );
        let sealed = seal_item(&key, &seed[..], nonce).ok_or(Fail::Invalid)?;
        Ok(LetterItem {
            public: codec::b64u(&public),
            version: *version,
            data: codec::b64u(&sealed),
        })
    }

    /// The worker encodes the protobuf binding. This operation signs only in
    /// the Letter key domain, never a caller-selected signing context.
    pub async fn sign_letter_key(&self, binding: &[u8]) -> Done<(String, String)> {
        let (_, _, id, sk) = self.held_key().await?;
        let input = [b"rchat-letter-key2\0".as_slice(), binding].concat();
        Ok((id.public, signed_by(&sk, &input)))
    }

    /// Recover and check a Letter item. With a wrap, release only that object's
    /// content key. Without one this is a recovery check for the setup screen.
    pub async fn open_letter(
        &self,
        item: &LetterItem,
        recipient: &str,
        object: &str,
        wrap: &[u8],
    ) -> Done<Option<String>> {
        let (row, sealing) = self.ready().await?;
        if !recipient
            .split_once('@')
            .is_some_and(|(name, host)| name == row.username && !host.is_empty())
            || recipient.contains('\0')
            || object.contains('\0')
        {
            return Err(Fail::Invalid);
        }
        let (_, keys) = self
            .items_keys(&row, sealing)
            .await?
            .ok_or(Fail::NoIdentity)?;
        let (_, items) = keys
            .iter()
            .find(|(v, _)| *v == item.version)
            .ok_or(Fail::NoIdentity)?;
        let public = codec::unb64u(&item.public).ok_or(Fail::Invalid)?;
        let key = Zeroizing::new(
            item_key(
                items,
                &row.username,
                "letter",
                &item_name(&public),
                item.version,
            )
            .ok_or(Fail::Invalid)?,
        );
        let sealed = codec::unb64u(&item.data).ok_or(Fail::Invalid)?;
        let seed = Zeroizing::new(open_item(&key, &sealed).ok_or(Fail::Invalid)?);
        let private = DecapsulationKey::from_seed(
            KEY_SUITE,
            seed.as_slice().try_into().map_err(|_| Fail::Invalid)?,
        );
        if private.encapsulation_key().encode() != public {
            return Err(Fail::Invalid);
        }
        if object.is_empty() && wrap.is_empty() {
            return Ok(None);
        }
        let info = format!("rchat-letter-wrap1\0{object}\0{recipient}");
        let k = Zeroizing::new(
            hpke::open(&private, info.as_bytes(), &[], wrap).map_err(|_| Fail::Invalid)?,
        );
        if k.len() != 32 {
            return Err(Fail::Invalid);
        }
        Ok(Some(codec::b64u(&k)))
    }
}
