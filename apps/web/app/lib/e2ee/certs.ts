// The records the account's keys sign about its key backup.
import { cat, lp, u32 } from './bytes'

// What the account identity key signs to name the key its backup header is sealed to.
export const backupPubsBytes = (username: string, version: number, phrasePub: Uint8Array) =>
  cat(lp('rchat backup pubs v2'), lp(username), u32(version), lp(phrasePub))

// What the recovery key signs to vouch for the account identity key.
export const aekBytes = (username: string, identityPub: Uint8Array, identitySeq: number) =>
  cat(lp('rchat e2ee aek v2'), lp(username), lp(identityPub), u32(identitySeq))
