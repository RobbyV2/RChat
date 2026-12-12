/// Semtech SX12xx frame limit and Meshtastic's packet header (firmware `RadioInterface.h`).
pub const LORA_MAX: usize = 255;
pub const MESH_HEADER: usize = 16;
/// AES-CCM channels and PKI direct messages append a 12-byte tag (`MESHTASTIC_AEAD_OVERHEAD`,
/// `MESHTASTIC_PKC_OVERHEAD`).
pub const MESH_TAG: usize = 12;
/// `Data` around our bytes: portnum 256..511 (tag + 2-byte varint), payload tag and 2-byte length,
/// bitfield (tag + 1 byte) that the firmware always sets on packets it originates.
pub const DATA_OVERHEAD: usize = 3 + 3 + 2;
/// The largest RChat frame that fits every Meshtastic channel kind (CTR, AES-CCM, PKI).
pub const FRAME_MAX: usize = LORA_MAX - MESH_HEADER - MESH_TAG - DATA_OVERHEAD;
/// On an AES-CTR channel (the firmware default) the 12 tag bytes are free.
pub const FRAME_MAX_CTR: usize = LORA_MAX - MESH_HEADER - DATA_OVERHEAD;
pub const HEAD: usize = 18;
/// The AES-GCM tag members check.
pub const TAG: usize = 16;
/// The uplink tag the instance (or a relaying member) checks before it stores anything.
pub const UPLINK_TAG: usize = 8;
/// Plaintext body bytes in one frame with no clear target.
pub const BODY_MAX: usize = FRAME_MAX - HEAD - TAG - UPLINK_TAG;
/// Text bytes in a message: the body less its flag byte, and less 7 with a mesh reply.
pub const TEXT_MAX: usize = BODY_MAX - 1;
pub const TEXT_MAX_REPLY: usize = BODY_MAX - 1 - 7;
/// Decoded text never exceeds this (a small frame can't expand into a large message).
pub const DECODED_MAX: usize = 4000;
