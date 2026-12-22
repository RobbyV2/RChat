// Signed P2P stage records share the same reducer and validation rules as hosted stage controls.
// Keeping this forwarding module lets the P2P transport depend on the record API without pulling
// a second, subtly different implementation into the client.
export {
  ROOM_SID,
  PENDING_PER_SIGNER,
  entryOf,
  keepPending,
  livePresence,
  pruneStage,
  reconcile,
  reduceP2p,
  validRecord,
  winnersDigest,
  type Accept,
  type Floors,
  type P2pCtx,
  type P2pStage,
  type PresenceFrame,
  type RecKind,
  type StageRecord,
  type StageStatus,
  type Validity,
} from '../room_stage'
