import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { b64u } from '../e2ee/bytes'
import { bytes, type LetterDevice, type LetterItem } from '../e2ee/letter_key'
import {
  KeyWrapSchema,
  LetterCoreSchema,
  LetterEntrySchema,
  LetterKind,
  SealedContentSchema,
  ShareKeySchema,
  SnapshotCoreSchema,
  SnapshotSchema,
  type LetterCore,
  type LetterEntry,
  type LetterFile,
  type SealedContent,
  type SealedFile,
  type ShareKey,
} from '../fed/gen/rchat/fed/v1/letters_pb'
import {
  CANNOT_OPEN,
  commitment,
  objectId,
  openContent,
  parentProof,
  random,
  sealContent,
  snapshotId,
  wrapContentKey,
} from './seal_crypto'
import { checkFileBudget, checkFilePairs, type encryptedFiles } from './seal_files'

type Attachments = Awaited<ReturnType<typeof encryptedFiles>>

export interface Opened {
  id: string
  raw: Uint8Array
  core: LetterCore
  key: Uint8Array
  content: SealedContent
  request?: boolean
  forwarded?: {
    author: string
    subject: string
    body: string
    metas: LetterFile[]
    files: SealedFile[]
  }
}
export interface WireCopy {
  core: string
  wrap?: string | null
  snapshot?: string | null
}
export interface Copy {
  id: string
  cid: string
  parent: string | null
  author: string
  reasons: string
  request?: boolean
  to?: string[]
  cc?: string[]
  sealed?: WireCopy | null
}

function snapshotOf(source: Opened, forwarder: string, key: Uint8Array, files: Attachments) {
  const { subject, body } = source.content
  const core = toBinary(
    SnapshotCoreSchema,
    create(SnapshotCoreSchema, {
      v: 1,
      source: source.id,
      author: source.core.author,
      ts: source.core.ts,
      forwarder,
      files: files.map(f => f.meta),
      sealed: sealContent(
        create(SealedContentSchema, { subject, body, files: files.map(f => f.secret) }),
        key
      ),
    })
  )
  return create(SnapshotSchema, { id: snapshotId(core), core })
}

export interface SealInput {
  author: string
  uid: string
  now: number
  to: string[]
  cc: string[]
  bcc: string[]
  subject: string
  body: string
  keys: ReadonlyMap<string, Uint8Array>
  files: Attachments
  forwardFiles?: Attachments
  parent?: Opened
  forward?: Opened
}

const entry = (value: string) => create(LetterEntrySchema, { who: { case: 'acct', value } })

export function buildSealed(input: SealInput) {
  const { author, uid, now, to, cc, bcc, subject, body, keys, files, parent, forward } = input
  if (parent && forward) throw new Error('Forward as a new letter.')
  if (forward?.request || parent?.request) throw new Error('Accept this letter request first.')
  const forwardFiles = input.forwardFiles ?? []
  if (forwardFiles.length && forwardFiles.length !== forward?.content.files.length)
    throw new Error('Could not include all forwarded files.')
  const blobs = [...files, ...forwardFiles]
  checkFileBudget(blobs.map(f => f.secret))
  const destinations = [author, ...to, ...cc, ...bcc]
  if (
    destinations.length < 2 ||
    destinations.length > 51 ||
    new Set(destinations).size !== destinations.length
  )
    throw new Error('Check the recipients before sending this letter.')
  const key = random(32)
  const path: ShareKey[] = parent
    ? [
        ...parent.content.keys.map(({ id, key }) => create(ShareKeySchema, { id, key })),
        create(ShareKeySchema, { id: parent.id, key: parent.key }),
      ]
    : []
  if (path.length > 199) throw new Error('This path is too long. Start a new letter.')
  const snapshot = forward && snapshotOf(forward, author, key, forwardFiles)
  const inner = create(SealedContentSchema, {
    subject,
    body,
    keys: path,
    files: files.map(f => f.secret),
  })
  const core = create(LetterCoreSchema, {
    v: 1,
    kind: snapshot ? LetterKind.FORWARD : LetterKind.MESSAGE,
    author,
    uid,
    ts: BigInt(now),
    to: to.map(entry),
    cc: cc.map(entry),
    files: files.map(f => f.meta),
    kc: commitment(key),
    sealed: sealContent(inner, key),
    share: snapshot ? [snapshot.id] : path.map(p => p.id),
    ...(parent
      ? {
          parent: parent.id,
          cid: parent.core.cid || parent.id,
          parentProof: parentProof(parent.raw, author, uid),
        }
      : { salt: random(16) }),
  })
  const raw = toBinary(LetterCoreSchema, core)
  const id = objectId(raw)
  const recipients = destinations.map(address => {
    const pub = keys.get(address)
    if (!pub) throw new Error(`${address} hasn't set up encryption.`)
    return wrapContentKey(pub, id, address, key)
  })
  return {
    core: b64u(raw),
    recipients,
    bcc,
    // API file positions are direct attachments followed by the snapshot's.
    files: blobs.map(f => f.data),
    snapshot: snapshot ? b64u(toBinary(SnapshotSchema, snapshot)) : null,
  }
}

function addresses(entries: LetterEntry[], projected?: string[]) {
  const values = entries.map(entry => {
    if (entry.who.case !== 'acct') throw new Error(CANNOT_OPEN)
    return entry.who.value
  })
  if (
    projected &&
    (projected.length !== values.length || values.some((a, i) => projected[i] !== a))
  )
    throw new Error(CANNOT_OPEN)
  return values
}

function read(copy: Copy, key: Uint8Array, address: string): Opened {
  if (!copy.sealed) throw new Error(CANNOT_OPEN)
  const raw = bytes(copy.sealed.core)
  if (objectId(raw) !== copy.id) throw new Error(CANNOT_OPEN)
  const core = fromBinary(LetterCoreSchema, raw)
  const to = addresses(core.to, copy.to)
  const cc = addresses(core.cc, copy.cc)
  const via =
    core.author === address
      ? 'author'
      : to.includes(address)
        ? 'to'
        : cc.includes(address)
          ? 'cc'
          : 'bcc'
  if (
    core.v !== 1 ||
    !core.uid ||
    core.ts <= 0n ||
    (copy.reasons !== 'chain' && copy.reasons !== via) ||
    new Set([core.author, ...to, ...cc]).size !== 1 + to.length + cc.length ||
    core.author !== copy.author ||
    !!core.cid !== !!core.parent ||
    core.salt.length !== (core.parent ? 0 : 16) ||
    core.parentProof.length !== (core.parent ? 32 : 0) ||
    (core.cid || copy.id) !== copy.cid ||
    (core.parent || null) !== copy.parent ||
    core.body ||
    core.subject
  )
    throw new Error(CANNOT_OPEN)
  const content = openContent(key, core.kc, core.sealed)
  const opened: Opened = { id: copy.id, raw, core, key, content }
  checkFilePairs(core.files, content.files)
  if (core.kind === LetterKind.FORWARD) {
    const snap = fromBinary(SnapshotSchema, bytes(copy.sealed.snapshot ?? ''))
    if (
      core.parent ||
      core.share.length !== 1 ||
      core.share[0] !== snap.id ||
      snapshotId(snap.core) !== snap.id ||
      content.keys.length !== 0
    )
      throw new Error(CANNOT_OPEN)
    const s = fromBinary(SnapshotCoreSchema, snap.core)
    if (
      s.forwarder !== core.author ||
      !s.author ||
      s.source.length !== 43 ||
      s.ts <= 0n ||
      s.subject ||
      s.body ||
      s.removed ||
      s.v !== 1
    )
      throw new Error(CANNOT_OPEN)
    if (!copy.request) {
      const inner = openContent(key, core.kc, s.sealed)
      if (inner.keys.length) throw new Error(CANNOT_OPEN)
      checkFilePairs(s.files, inner.files)
      checkFileBudget([...content.files, ...inner.files])
      opened.forwarded = {
        author: s.author,
        body: inner.body,
        subject: inner.subject,
        metas: s.files,
        files: inner.files,
      }
    }
  } else if (
    core.kind !== LetterKind.MESSAGE ||
    copy.sealed.snapshot != null ||
    new Set(core.share).size !== core.share.length ||
    (core.share[0] ?? '') !== core.cid ||
    core.share.length !== content.keys.length ||
    core.share.some((id, i) => content.keys[i].id !== id || content.keys[i].key.length !== 32) ||
    (core.share.at(-1) ?? '') !== core.parent
  )
    throw new Error(CANNOT_OPEN)
  if (copy.request) {
    opened.request = true
    opened.content = create(SealedContentSchema, {
      subject: content.subject,
      body: [...content.body].slice(0, 2000 - [...content.subject].length).join(''),
    })
  }
  return opened
}

// Keys inside a checked reply open only held ancestors. A direct message
// always needs a wrap for this account, including the author's own copy.
export async function openCopies(
  copies: Copy[],
  address: string,
  items: LetterItem[],
  device: Pick<LetterDevice, 'openLetter'>
) {
  const opened = new Map<string, Opened>()
  const byId = new Map(copies.map(c => [c.id, c]))
  for (const copy of copies) {
    if (!copy.sealed?.wrap || copy.reasons === 'chain') continue
    try {
      const wrap = fromBinary(KeyWrapSchema, bytes(copy.sealed.wrap))
      const item = items.find(i => i.public === wrap.key)
      if (!item || wrap.object !== copy.id) continue
      const key = await device.openLetter(item, address, copy.id, wrap.wrap)
      if (!key) continue
      const message = read(copy, bytes(key), address)
      opened.set(copy.id, message)
      let previous = copy.parent
      for (const p of [...message.content.keys].reverse()) {
        const older = byId.get(p.id)
        if (!older || older.cid !== copy.cid || previous !== p.id) break
        previous = older.parent
        if (older.reasons === 'chain' && !older.request && !opened.has(p.id))
          opened.set(p.id, read(older, p.key, address))
      }
    } catch {
      // A missing item, damaged wrap or failed commitment locks just this copy.
    }
  }
  return opened
}
