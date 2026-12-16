//! The key chain of a P2P identity made with a recovery key, as the client's `p2p/chain.ts` reads
//! it: the creation record (`n = 0`, signed by the identity key and the recovery key) and the
//! chain records after it, each signed by the recovery key in force. Both are closed formats, and
//! a record's identity is the SHA-256 of its canonical JSON without its signatures.
//!
//! Keys are named by their Ed25519 ids, and every signature is a hybrid one by the hybrid key of
//! the same seed, which the chain carries (`ikh`, `rkh`, `pkh`).

use rchat_crypto::sig::VerifyingKey;

pub use rchat_p2p_proto::canonical::canonical;
pub use rchat_p2p_proto::chain::{
    BindingError, CHAIN_MAX, Chain, ChainError, Head, KEEP_MAX, KEYS_BYTES, KEYS_RECORDS,
    binding_head, keys_fit, read, verify,
};

use crate::identity::p2p_key;

/// A key of a chain: a P2P key, whose point has only this encoding.
pub fn key(id: &str) -> Option<VerifyingKey> {
    p2p_key(id)
}

#[cfg(test)]
pub(crate) mod tests;
