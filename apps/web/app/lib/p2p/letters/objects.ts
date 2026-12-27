import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { isRecord } from '../../bytes'
import { sha256 } from '../../crypto/hash'
import {
  LetterCoreSchema,
  LetterKind,
  LetterObjectSchema,
  type LetterCore,
  type LetterEntry,
} from '../../fed/gen/rchat/fed/v1/letters_pb'
import type { LetterDraft } from '../../letters/types'
import type { ForwardQuote } from '../../letters/forward'
import { parseAddress } from '../../letters/address'
import { MAX_BYTES, MAX_FILES } from '../../letters/attachments'
import { checkBadge, checkInstance, type MixedBridge } from '../../letters/mixed_auth'
import { objectId, parentProof } from '../../letters/seal_crypto'
import { anything, parseJson } from '../../schema'
import {
  b64u,
  bytesOf,
  concat,
  equalBytes,
  fromB64u,
  fromUtf8,
  randomBytes,
  utf8,
} from '../canonical'
import type { Attachment } from '../content'
import { blockCount, EMPTY_ROOT } from '../hashing'
import { hybridSign, isKeyId, pinDigest, verifyCert, verifyHybrid, verifyHybridSig } from '../keys'
import type { P2pNode } from '../node'
import { badSignature, malformed, Strike } from '../strike'
import { readSnapshots, signedBytes, signSnapshots, snapshotWire } from './snapshots'

export const MAX_DEPTH = 500
export const MAX_RECIPIENTS = 50
export const MAX_BODY = 20_000
export const MAX_SUBJECT = 200
export const address = (ik: string) => 'p2p:' + ik
export const peerIdOf = (addr: string) => (addr.startsWith('p2p:') ? addr.slice(4) : '')
export const isAccount = (addr: string) =>
  addr.includes('@') && parseAddress(addr, '').valid && parseAddress(addr, '').value === addr
export const authorAddress = (from: string) => (isAccount(from) ? from : address(from))
export const isId = (id: unknown): id is string =>
  typeof id === 'string' && id.length === 43 && bytesOf(id, 32) !== null

export const blind = (salt: Uint8Array, ik: string) =>
  b64u(sha256(concat(utf8('rchat-letter-p2p2\0'), salt, utf8('\0' + ik)))).slice(0, 22)

export type Field = 'to' | 'cc' | 'bcc'
export interface Destination {
  peer: string
  via: Field
}

export interface Accounts {
  to: string[]
  cc: string[]
  bcc: string[]
}

export const entries = (
  field: 'to' | 'cc',
  salt: Uint8Array,
  recipients: Destination[],
  accounts?: Accounts
) => [
  ...(accounts?.[field] ?? []).map(value => ({ who: { case: 'acct' as const, value } })),
  ...recipients
    .filter(r => r.via === field)
    .map(r => ({
      who: { case: 'p2p' as const, value: { blind: blind(salt, r.peer) } },
    })),
]

export interface SignedMessage {
  id: string
  cid: string
  from: string
  to: string[]
  cc: string[]
  files: Attachment[]
  core: LetterCore
  bytes: Uint8Array
  wire: string
  /** Original encoded Snapshot objects, preserved through replies and retries. */
  snapshots?: string[]
  quotes?: ForwardQuote[]
}

// A forward's share contains snapshot ids, which grant no source holdings.
export const ancestors = (m: SignedMessage) =>
  m.core.kind === LetterKind.FORWARD ? [] : m.core.share

export const fieldFor = (m: SignedMessage, salt: Uint8Array, ik: string): Field => {
  const entry = blind(salt, ik)
  return m.to.includes(entry) ? 'to' : m.cc.includes(entry) ? 'cc' : 'bcc'
}

export function checkText(subject: string, body: string, files: number) {
  if (!body.trim() && !files) throw new Error('Write a message or attach a file.')
  if (!subject.isWellFormed() || !body.isWellFormed() || /[\r\n]/.test(subject))
    throw new Error('Check the subject and message text.')
  if (Array.from(subject).length > MAX_SUBJECT || Array.from(body).length > MAX_BODY)
    throw new Error('Use up to 200 characters for the subject and 20,000 for the message.')
}

export function signMessage(
  node: P2pNode,
  draft: LetterDraft,
  recipients: Destination[],
  path: SignedMessage[],
  files: Attachment[],
  at: number,
  accounts?: Accounts,
  binding = '',
  forward?: { sources: SignedMessage[]; includeFiles: boolean }
): SignedMessage {
  const keys = node.author()
  const hybrid = node.deviceProof
  if (!keys || !hybrid) throw new Error('This identity cannot sign here.')
  const salt = path[0]?.core.salt ?? randomBytes(16)
  const parent = path.at(-1)
  const author = address(node.ik)
  if (forward && (parent || draft.parent || draft.cid || files.length || draft.sealed))
    throw new Error('Forward the selected messages in a new plain letter.')
  const snapshots = forward && signSnapshots(node, forward.sources, forward.includeFiles)
  const core = create(LetterCoreSchema, {
    v: 1,
    kind: snapshots ? LetterKind.FORWARD : LetterKind.MESSAGE,
    author,
    cid: parent?.cid,
    parent: parent?.id,
    share: snapshots ? snapshots.map(s => s.id) : path.map(x => x.id),
    parentProof: parent ? parentProof(parent.bytes, author, '') : undefined,
    salt: parent ? undefined : salt,
    to: entries('to', salt, recipients, accounts),
    cc: entries('cc', salt, recipients, accounts),
    subject: parent?.core.subject ?? draft.subject.trim(),
    body: draft.body,
    ts: BigInt(at),
    // P2P files use the existing verified SHA-256 block root as the blob address.
    files: files.map(f => ({
      name: f.name,
      mime: f.mime,
      size: BigInt(f.size),
      sha256: fromB64u(f.h),
    })),
  })
  const bytes = toBinary(LetterCoreSchema, core)
  const object = create(LetterObjectSchema, {
    id: objectId(bytes),
    binding,
    core: bytes,
    seal: hybridSign(keys.dk.sk, signedBytes(bytes)),
    certs: utf8(JSON.stringify({ cert: node.cert, up: b64u(hybrid.up), hcert: hybrid.hcert })),
  })
  const value = readObject(
    b64u(toBinary(LetterObjectSchema, object)),
    undefined,
    snapshots?.map(s => s.wire)
  )
  if (!value || typeof value === 'string') throw new Error('Could not sign this letter.')
  return value
}

const entry = (e: LetterEntry) => {
  if (e.who.case === 'acct' && isAccount(e.who.value)) return e.who.value
  const value = e.who.case === 'p2p' && e.who.value.blind
  if (!value || !/^[a-zA-Z0-9_-]{22}$/.test(value)) throw malformed('letter recipient')
  return value
}

// An unsupported version is ignored. A sealed object gets an explicit unsupported
// acknowledgement. It must never appear as an empty, plain letter.
export function readObject(
  wire: string,
  verifyFor?: P2pNode,
  snapshots: string[] = []
): SignedMessage | string | null {
  try {
    if (wire.length > 200_000) throw malformed('letter size')
    const object = fromBinary(LetterObjectSchema, fromB64u(wire))
    const { id, core: bytes, seal, certs } = object
    if (id !== objectId(bytes)) throw badSignature('letter id')
    const core = fromBinary(LetterCoreSchema, bytes)
    if (core.v !== 1 || (core.kind !== LetterKind.MESSAGE && core.kind !== LetterKind.FORWARD))
      return null
    if (core.kc.length || core.sealed.length) return id
    const account = isAccount(core.author)
    const from = account ? core.author : peerIdOf(core.author)
    if (
      (account
        ? !!verifyFor ||
          !core.uid ||
          core.uid.length > 128 ||
          certs.length ||
          object.binding ||
          !seal.length
        : !isKeyId(from) || core.uid || object.binding.length > 12000) ||
      core.ts <= 0n ||
      core.ts > BigInt(Number.MAX_SAFE_INTEGER) ||
      core.to.length + core.cc.length > MAX_RECIPIENTS ||
      core.files.length > MAX_FILES ||
      core.share.length >= MAX_DEPTH ||
      !core.share.every(isId)
    )
      throw malformed('letter core')
    const checked = readSnapshots(core, snapshots, bytes.length)
    checkText(core.subject, core.body, core.files.length + checked.length)
    for (const { quote } of checked) checkText(quote.subject, quote.body, 1)
    const to = core.to.map(entry)
    const cc = core.cc.map(entry)
    if (!account && !object.binding && [...to, ...cc].some(isAccount))
      throw malformed('letter badge')
    if (new Set([...to, ...cc]).size !== to.length + cc.length) throw malformed('letter recipients')
    let total = 0
    const files = (checked.length ? checked.flatMap(s => s.files) : core.files).map(f => {
      const h = b64u(f.sha256)
      const size = Number(f.size)
      total += size
      if (
        f.sha256.length !== 32 ||
        total > MAX_BYTES ||
        (!size && h !== EMPTY_ROOT) ||
        !f.name.trim() ||
        f.name.length > 512 ||
        f.mime.length > 127 ||
        /[\0\r\n]/.test(f.name + f.mime)
      )
        throw malformed('letter file')
      return { h, size, blocks: blockCount(size), name: f.name, mime: f.mime }
    })
    if (verifyFor) {
      if (certs.length > 30_000) throw malformed('letter certificate')
      const read = parseJson(fromUtf8(certs), anything)
      const c = read.ok ? read.value : null
      if (!isRecord(c) || !verifyCert(c.cert, from) || typeof c.up !== 'string')
        throw badSignature('letter certificate')
      const dk = c.cert.dk
      const hybrid = verifyHybrid(from, dk, fromB64u(c.up), c.hcert)
      const pin = verifyFor.identityPin(from)
      if (
        !hybrid ||
        (pin && pin !== pinDigest(hybrid.pin)) ||
        verifyFor
          .anyDevicesOf(from)
          ?.revocations.some(r => r.dk === dk && Number(core.ts) * 1000 >= r.revoked_at) ||
        !verifyHybridSig(hybrid.dkh, signedBytes(bytes), seal) ||
        checked.some(({ snap }) => !verifyHybridSig(hybrid.dkh, signedBytes(snap.core), snap.seal))
      )
        throw badSignature('letter')
    }
    return {
      id,
      cid: core.cid || id,
      from,
      to,
      cc,
      files,
      core,
      bytes,
      wire,
      ...(checked.length ? { snapshots, quotes: checked.map(s => s.quote) } : {}),
    }
  } catch (e) {
    if (e instanceof Strike) throw e
    throw malformed('letter object')
  }
}

// A synchronous read with a node authenticates only device signatures. Network
// reads of account objects must also authenticate the complete instance seal.
export async function incomingObject(
  wire: string,
  node: P2pNode,
  bridge?: MixedBridge,
  snapshots?: string[]
) {
  const message = readObject(wire, undefined, snapshots)
  if (!message || typeof message === 'string') return message
  const obj = fromBinary(LetterObjectSchema, fromB64u(wire))
  if (isAccount(message.from)) {
    if (!bridge) throw badSignature('letter issuer unavailable')
    await checkInstance(bridge, obj, message.core)
    for (const raw of message.snapshots ?? [])
      await checkInstance(bridge, snapshotWire(raw), message.core, 'snap')
  } else {
    readObject(wire, node, snapshots)
    if (obj.binding) {
      if (!bridge) throw badSignature('letter badge unavailable')
      await checkBadge(bridge, obj.binding, message.from, Number(message.core.ts))
    }
  }
  return message
}

// Path closure is checked before a single row is committed. No extra objects, forks,
// reordered or repeated ancestors, or replies that know only another message's id.
export function checkPath(path: SignedMessage[]) {
  const root = path[0]
  if (!root || path.length > MAX_DEPTH || new Set(path.map(m => m.id)).size !== path.length)
    throw malformed('letter path')
  for (const [i, m] of path.entries()) {
    const c = m.core
    const parent = path[i - 1]
    const earlier = ancestors(m)
    if (
      c.cid !== (parent ? root.id : '') ||
      c.parent !== (parent?.id ?? '') ||
      earlier.length !== i ||
      earlier.some((id, j) => path[j].id !== id) ||
      (c.kind === LetterKind.FORWARD &&
        (!m.snapshots?.length || m.snapshots.length !== c.share.length)) ||
      c.salt.length !== (parent ? 0 : 16) ||
      (parent
        ? !equalBytes(c.parentProof, parentProof(parent.bytes, c.author, c.uid))
        : c.parentProof.length !== 0)
    )
      throw malformed('letter path')
  }
}
