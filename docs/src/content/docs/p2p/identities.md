---
title: Identities
description: Identity keys, device keys, recovery keys, contact cards, safety numbers and account badges.
sidebar:
  order: 1
---

A P2P identity uses an Ed25519 key pair stored on the device. An instance can relay signaling and vouch for the identity without holding the private keys. The Rust modules `keys.rs`, `chain.rs` and `card.rs` in `crates/p2p-proto/src` define the formats. The key chain also determines the safety number.

## Keys

| Key               | What it does                                                                                                                 |
| ----------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| Identity key (IK) | The long-term "who", identified by the 43-character base64url public key.                                                    |
| Device key (DK)   | One per browser profile; runs handshakes and signs events. Certified by the identity key with `{v, ik, dk, created, label}`. |
| Recovery key      | Present on identities made with a recovery phrase; signs the identity's key chain.                                           |

An identity made with a recovery phrase has a key chain: a creation record signed by the identity key and the recovery key, then up to 8 chain records, each signed by the active recovery key. The chain lets the owner replace and revoke keys from the phrase. You can [move an identity](/docs/use/p2p/#move-to-another-device) through a paired device, an encrypted file or an encrypted backup on your site. A P2P key phrase encodes the identity seed as 24 BIP39 words. It restores that key with a new device certificate and leaves the other device certificates valid.

## Hybrid keys

Each identity key and device key also derives a hybrid key (Ed25519 and ML-DSA-65) from one seed, reusing the Ed25519 key so ids do not change. The identity's upgrade statement binds the two: the identity key signs the hybrid key, and the hybrid key signs back under the context `rchat-p2p-upgrade1`. A hybrid device certificate `{v, ik, dk, dkh}`, signed by the hybrid identity key, binds a device key to the matching hybrid key.

Both travel in the hybrid handshake ([Rooms](/docs/p2p/rooms/)). A device pins each identity to the first hybrid key presented. Afterwards, any classical handshake from the identity is refused, and a conflicting upgrade statement triggers a warning in the verify dialog. The verify dialog marks a contact quantum-safe once the contact's identity has presented a hybrid key.

Key chains are signed hybrid throughout. Records name keys by their Ed25519 ids and carry the hybrid keys a verifier checks against: the creation record `ikh`, `rkh` and `pkh`, a chain record `pkh` (and `rkh` on a reset), and v2 certificates and profiles their primary's `pkh`, which must match the chain's. A `{cr, chain}` holds at most 9 records and 144 KiB of canonical JSON.

Every signature covers a domain tag and the canonical JSON of the record. A signature made for one kind of record never verifies as another. Canonical JSON is the RFC 8785 subset in `crates/p2p-proto/src/canonical.rs`: keys sorted by UTF-16 code units, no whitespace, integers only within 2^53 - 1, and strings in NFC. Records that break these rules are refused.

| Tag                                                                                                 | Signed record                                                                                     |
| --------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `rchat-p2p-cert1`                                                                                   | Device certificate                                                                                |
| `rchat-p2p-revoke1`                                                                                 | Device revocation                                                                                 |
| `rchat-p2p-profile1`                                                                                | Profile (name and picture)                                                                        |
| `rchat-p2p-succ1`                                                                                   | Succession to a new identity                                                                      |
| `rchat-p2p-bind1`                                                                                   | Proof for an account badge                                                                        |
| `rchat-p2p-ev1`, `rchat-p2p-sig1`                                                                   | DM events                                                                                         |
| `rchat-p2p-ev2`, `rchat-p2p-sig2`                                                                   | P2P server events                                                                                 |
| `rchat-p2p-create1`, `rchat-p2p-chain1`                                                             | The creation record and chain records of an identity with a key chain                             |
| `rchat-p2p-cert2`, `rchat-p2p-crevoke2`, `rchat-p2p-profile2`, `rchat-p2p-succ2`, `rchat-p2p-bind2` | Certificates, revocations, profiles, successions and badge proofs of an identity with a key chain |

## Contact cards

A contact card is `rcp1.` followed by base64url of the deflated canonical JSON. The card carries the identity key, device certificates, a claimed name and the signaling instance. Adding a card makes the contact outgoing until the other side accepts. An identity that reaches you first lands in Message requests, and accepting makes the contact mutual.

The name on a card is only a claim. A custom contact name overrides the claimed name locally, and the safety number confirms the contact's key.

## Safety numbers

A safety number is 60 digits in 12 groups of 5. Each identity contributes 30 digits: SHA-512 iterated 5200 times over a version, the identity key (plus the recovery key digest, if present) and a fixed string. Both sides sort the two halves by key to produce an identical number. Comparing the number, or scanning the other device's QR code (`rcv1.`), confirms the contact.

## Account badges

An account on an instance can show "Confirmed as alice@host" on a P2P identity. `POST /api/v1/identity/p2p_binding` takes a signature by the identity key (or, for an identity with a key chain, by a primary key of one of the chain heads) and answers with a JWT that states `username@host` holds the key. The token lasts 7 days, and the app requests a new JWT every day while the badge is on. Peers verify the JWT against `/.well-known/jwks.json` on the issuing instance. Nothing is stored, so a binding cannot be revoked before expiry.
