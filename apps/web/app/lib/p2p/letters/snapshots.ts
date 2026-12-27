// A forwarder attests to a fresh, read-only copy. Never send the source core,
// its recipients, its badge, its earlier keys, or a contact's local label.
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import {
  LetterKind,
  SnapshotCoreSchema,
  SnapshotSchema,
  type LetterCore,
  type Snapshot,
} from '../../fed/gen/rchat/fed/v1/letters_pb'
import { parseAddress } from '../../letters/address'
import { MAX_FILES } from '../../letters/attachments'
import type { ForwardQuote } from '../../letters/forward'
import { snapshotId } from '../../letters/seal_crypto'
import { b64u, bytesOf, concat, fromB64u, utf8 } from '../canonical'
import { hybridSign, isKeyId } from '../keys'
import type { P2pNode } from '../node'
import { badSignature, malformed } from '../strike'
import type { SignedMessage } from './objects'

export const MAX_SNAPSHOTS = 200
export const SNAPSHOT_BYTES = 2 * 1024 * 1024
export const signedBytes = (bytes: Uint8Array) => concat(utf8('rchat-letter-p2p-sig1\0'), bytes)

export function signSnapshots(node: P2pNode, selected: SignedMessage[], files: boolean) {
  const keys = node.author()
  if (!keys || !node.deviceProof) throw new Error('This identity cannot sign here.')
  if (!selected.length || selected.length > MAX_SNAPSHOTS)
    throw new Error('Select up to 200 messages to forward.')
  let size = 0
  return selected.map(m => {
    const source = m.core
    if (source.kc.length || source.sealed.length)
      throw new Error('Sealed messages cannot be forwarded in a plain letter.')
    const core = toBinary(
      SnapshotCoreSchema,
      create(SnapshotCoreSchema, {
        v: 1,
        source: m.id,
        author: source.author,
        ts: source.ts,
        subject: source.subject,
        body: source.body,
        forwarder: 'p2p:' + node.ik,
        files: files
          ? source.files.map(({ name, mime, size, sha256 }) => ({ name, mime, size, sha256 }))
          : [],
      })
    )
    const id = snapshotId(core)
    const seal = hybridSign(keys.dk.sk, signedBytes(core))
    const raw = toBinary(SnapshotSchema, create(SnapshotSchema, { id, core, seal }))
    size += raw.length
    if (size > SNAPSHOT_BYTES) throw new Error('Select fewer messages to forward.')
    return { id, wire: b64u(raw) }
  })
}

function validAuthor(address: string) {
  if (address.startsWith('p2p:')) return isKeyId(address.slice(4))
  const parsed = parseAddress(address, '')
  return parsed.valid && parsed.value === address && !parsed.p2p
}

export function readSnapshots(root: LetterCore, encoded: string[], rootLength: number) {
  if (root.kind !== LetterKind.FORWARD) {
    if (encoded.length) throw malformed('unexpected letter snapshots')
    return []
  }
  if (
    root.cid ||
    root.parent ||
    root.parentProof.length ||
    root.salt.length !== 16 ||
    root.files.length ||
    !encoded.length ||
    encoded.length > MAX_SNAPSHOTS ||
    encoded.length !== root.share.length ||
    new Set(root.share).size !== encoded.length
  )
    throw malformed('letter forward')
  const sources = new Set<string>()
  let size = rootLength
  let fileStart = 0
  return encoded.map((value, i) => {
    if (typeof value !== 'string' || value.length > 200_000) throw malformed('letter snapshot')
    const raw = fromB64u(value)
    size += raw.length
    if (size > SNAPSHOT_BYTES) throw malformed('letter snapshot size')
    const snap = fromBinary(SnapshotSchema, raw)
    if (
      snap.id !== root.share[i] ||
      snapshotId(snap.core) !== snap.id ||
      !snap.seal.length ||
      snap.seal.length > 8192
    )
      throw badSignature('letter snapshot id')
    const c = fromBinary(SnapshotCoreSchema, snap.core)
    if (
      c.v !== 1 ||
      c.forwarder !== root.author ||
      c.sealed.length ||
      c.removed ||
      c.source.length !== 43 ||
      !bytesOf(c.source, 32) ||
      sources.has(c.source) ||
      !validAuthor(c.author) ||
      c.ts <= 0n ||
      c.ts > BigInt(Number.MAX_SAFE_INTEGER) ||
      /[\0\n\r]/.test(c.subject) ||
      c.body.includes('\0') ||
      fileStart + c.files.length > MAX_FILES
    )
      throw malformed('letter snapshot')
    sources.add(c.source)
    const quote: ForwardQuote = {
      source: c.source,
      author: c.author,
      ts: Number(c.ts),
      subject: c.subject,
      body: c.body,
      file_start: fileStart,
      files: c.files.map(f => ({ name: f.name, root: b64u(f.sha256), size: Number(f.size) })),
    }
    fileStart += c.files.length
    return { snap, quote, files: c.files }
  })
}

// The enclosing root determines the issuer and identity; snapshots cannot
// select an unrelated instance to contact or a different author to trust.
export const snapshotWire = (encoded: string): Snapshot =>
  fromBinary(SnapshotSchema, fromB64u(encoded))
