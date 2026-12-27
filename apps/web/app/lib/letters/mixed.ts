// Only this boundary turns local peer selections into wire recipients. No
// contact id, local display name or raw draft is an account API argument.
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import {
  LetterCoreSchema,
  LetterKind,
  LetterObjectSchema,
} from '../fed/gen/rchat/fed/v1/letters_pb'
import { b64u, bytesOf, equalBytes, fromB64u, randomBytes } from '../p2p/canonical'
import { fits } from '../p2p/letters/frames'
import {
  blind,
  checkPath,
  checkText,
  entries,
  incomingObject,
  isAccount,
  MAX_DEPTH,
  MAX_RECIPIENTS,
  peerIdOf,
  readObject,
  type Destination,
  type Accounts,
  type SignedMessage,
} from '../p2p/letters/objects'
import type { Attachment } from '../p2p/content'
import { ready as cryptoReady } from '../crypto/load'
import type { P2pNode } from '../p2p/node'
import { isContact } from '../p2p/letters/store'
import { forwardInput, type ForwardSelection } from './forward'
import { normalizeAddress } from './address'
import { checkBadge, checkInstance, type MixedBridge } from './mixed_auth'
import type { LetterDraft } from './types'

export const allAddresses = (draft: Pick<LetterDraft, 'to' | 'cc' | 'bcc'>) => [
  ...draft.to,
  ...draft.cc,
  ...draft.bcc,
]

export function splitRecipients(draft: LetterDraft, node?: P2pNode, bridge?: MixedBridge) {
  if (draft.sealed) throw new Error('Sealed letters need encrypted delivery.')
  const dest: Destination[] = []
  const accounts: Accounts = { to: [], cc: [], bcc: [] }
  const seen = new Set<string>()
  for (const via of ['to', 'cc', 'bcc'] as const) {
    for (const addr of draft[via]) {
      const peer = peerIdOf(addr)
      if (!peer && bridge) {
        const value = normalizeAddress(addr, bridge.author.split('@')[1])
        if (!isAccount(value)) throw new Error('Check the account address.')
        if (!seen.has(value)) accounts[via].push(value)
        seen.add(value)
        continue
      }
      if (!peer || !node || peer === node.ik || !isContact(node.contact(peer)))
        throw new Error('Choose current P2P contacts of this identity.')
      if (!seen.has(addr)) dest.push({ peer, via })
      seen.add(addr)
    }
  }
  if (!seen.size || seen.size > MAX_RECIPIENTS)
    throw new Error('Choose between 1 and 50 contacts or accounts.')
  return { dest, accounts }
}

export const badgeNeeded =
  'Turn on your account badge for this identity before sending mixed letters.'

export async function badgeOf(node: P2pNode, bridge: MixedBridge, now: number) {
  const token = node.binding
  if (!token || node.badge?.sub !== bridge.author) throw new Error(badgeNeeded)
  await checkBadge(bridge, token, node.ik, now, bridge.author)
  if (node.binding !== token) throw new Error(badgeNeeded)
  return token
}

export async function submitPeer(
  bridge: MixedBridge,
  path: SignedMessage[],
  accounts: Accounts,
  upload: () => Promise<string[]>
) {
  const direct = path.at(-1)!
  const earlier = path.slice(0, -1)
  // Never upload authors of a peer-only branch who have not written to accounts.
  if (
    earlier.some(
      m => !isAccount(m.from) && !fromBinary(LetterObjectSchema, fromB64u(m.wire)).binding
    )
  )
    throw new Error('Start a new letter to add accounts to a P2P-only branch.')
  const files = await upload()
  const {
    created,
    path: received,
    snapshots,
  } = await bridge.submit({
    object: direct.wire,
    files,
    bcc: accounts.bcc,
    path: earlier.map(m => m.wire),
    ...(path[0].snapshots?.length ? { snapshots: path[0].snapshots } : {}),
  })
  if (
    created.id !== direct.id ||
    created.cid !== direct.cid ||
    received.length !== path.length ||
    received.some((wire, i) => wire !== path[i].wire) ||
    (snapshots?.length ?? 0) !== (path[0].snapshots?.length ?? 0) ||
    snapshots?.some((s, i) => s !== path[0].snapshots?.[i])
  )
    throw new Error(
      'Could not confirm the account delivery. Check your recipients before retrying.'
    )
  return created
}

export interface Carrier {
  node: P2pNode
  current: () => boolean
  enqueue: (path: SignedMessage[], dest: Destination[]) => Promise<void>
}

// The sender supplies the root salt, so the server never needs a contact
// list. It supplies its own uid, path, proof and seal for the account.
export async function submitAccount(
  bridge: MixedBridge,
  draft: LetterDraft,
  rootSalt: string | undefined,
  now: number,
  carrier?: Carrier,
  attachments: Attachment[] = [],
  upload: () => Promise<string[]> = async () => []
) {
  await cryptoReady()
  const { dest, accounts } = splitRecipients(draft, carrier?.node, bridge)
  checkText(draft.subject, draft.body, attachments.length)
  if (!allAddresses(accounts).length && !dest.length) throw new Error('Add a recipient.')
  if (allAddresses(accounts).includes(bridge.author))
    throw new Error('Remove your own account from recipients.')
  // An account-only reply needs no blinding key. The instance derives the
  // proof from the exact parent its caller holds, including legacy JSON.
  const salt = !draft.parent
    ? randomBytes(16)
    : dest.length
      ? bytesOf(rootSalt, 16)
      : new Uint8Array()
  if (!salt || !!draft.cid !== !!draft.parent)
    throw new Error('Start a new mixed letter. This message has no signed path.')
  const core = create(LetterCoreSchema, {
    v: 1,
    kind: LetterKind.MESSAGE,
    ts: BigInt(now),
    author: bridge.author,
    cid: draft.cid,
    parent: draft.parent,
    salt: draft.parent ? undefined : salt,
    to: entries('to', salt, dest, accounts),
    cc: entries('cc', salt, dest, accounts),
    subject: draft.subject.trim(),
    body: draft.body,
    files: attachments.map(f => ({
      name: f.name,
      mime: f.mime,
      sha256: fromB64u(f.h),
      size: BigInt(f.size),
    })),
  })
  const template = create(LetterObjectSchema, { core: toBinary(LetterCoreSchema, core) })
  const token = carrier && dest.length ? await badgeOf(carrier.node, bridge, now) : undefined
  if (carrier && !carrier.current()) throw new Error('The carrier changed. Reopen Letters.')
  const files = await upload()
  if (carrier && (!carrier.current() || token !== carrier.node.binding))
    throw new Error('The carrier changed. Reopen Letters.')
  const {
    created,
    path: returned,
    snapshots,
  } = await bridge.submit({
    files,
    object: b64u(toBinary(LetterObjectSchema, template)),
    bcc: [
      ...accounts.bcc,
      ...dest.filter(d => d.via === 'bcc').map(d => 'p2p~' + blind(salt, d.peer)),
    ],
    ...(token ? { carrier: token } : {}),
    path: [],
  })
  try {
    if (!returned.length || returned.length > MAX_DEPTH) throw new Error()
    const wire = returned.at(-1)!
    const direct = readObject(wire)
    if (
      !direct ||
      typeof direct === 'string' ||
      direct.from !== bridge.author ||
      direct.id !== created.id ||
      direct.cid !== created.cid ||
      (draft.cid && draft.cid !== direct.cid)
    )
      throw new Error()
    await checkInstance(bridge, fromBinary(LetterObjectSchema, fromB64u(wire)), direct.core)
    const expected = create(LetterCoreSchema, {
      ...core,
      ts: direct.core.ts,
      uid: direct.core.uid,
      share: direct.core.share,
      parentProof: direct.core.parentProof,
    })
    if (!equalBytes(toBinary(LetterCoreSchema, expected), direct.bytes)) throw new Error()
    if (carrier && dest.length) {
      const path: SignedMessage[] = []
      for (const ancestor of returned.slice(0, -1)) {
        const m = await incomingObject(
          ancestor,
          carrier.node,
          bridge,
          path.length ? undefined : snapshots
        )
        if (!m || typeof m === 'string') throw new Error()
        path.push(m)
      }
      if (!path.length && snapshots?.length) throw new Error()
      path.push(direct)
      checkPath(path)
      if (
        !fits(path) ||
        !equalBytes(path[0].core.salt, salt) ||
        !carrier.current() ||
        token !== carrier.node.binding
      )
        throw new Error()
      await carrier.enqueue(path, dest)
    }
    return created
  } catch {
    throw new Error(
      'The instance accepted this letter, but peer delivery could not be confirmed. Check Sent before retrying.'
    )
  }
}

function matchingQuotes(message: SignedMessage, selection: ForwardSelection) {
  const quotes = message.quotes
  if (!quotes || quotes.length !== selection.quotes.length) return false
  const home = message.core.author.split('@')[1]
  // The instance orders snapshots by their original timestamps. The IDs,
  // not the preview order, identify which accepted copies the user chose.
  const selected = new Map(selection.quotes.map(q => [q.source, q]))
  return quotes.every(q => {
    const preview = selected.get(q.source)
    if (!preview || !selected.delete(q.source)) return false
    const files = q.files ?? []
    const expected = selection.includeFiles ? (preview.files ?? []) : []
    return (
      q.author === normalizeAddress(preview.author, home) &&
      q.subject === preview.subject &&
      q.body === preview.body &&
      q.ts === preview.ts &&
      files.length === expected.length &&
      files.every(
        (f, j) =>
          f.name === expected[j].name && f.size === expected[j].size && f.root === expected[j].root
      )
    )
  })
}

// A hosted forward sends only source references and the private, blinded
// envelope. The instance signs its own snapshots. Authenticate and compare
// the result with the selection before relaying a single byte to any peer.
export async function submitForward(
  bridge: MixedBridge,
  draft: LetterDraft,
  selection: ForwardSelection,
  now: number,
  carrier: Carrier
) {
  if (!bridge.forward) throw new Error('Forwarding to peers is unavailable.')
  const { dest, accounts } = splitRecipients(draft, carrier.node, bridge)
  if (!dest.length || allAddresses(accounts).includes(bridge.author))
    throw new Error('Choose peer contacts and remove your own account from recipients.')
  const salt = randomBytes(16)
  const targets = (via: Destination['via']) => [
    ...accounts[via],
    ...dest.filter(d => d.via === via).map(d => 'p2p~' + blind(salt, d.peer)),
  ]
  const input = forwardInput(selection, {
    ...draft,
    to: targets('to'),
    cc: targets('cc'),
    bcc: targets('bcc'),
  })
  const token = await badgeOf(carrier.node, bridge, now)
  if (!carrier.current()) throw new Error('The carrier changed. Reopen Letters.')
  const result = await bridge.forward({ ...input, carrier: token, salt: b64u(salt) })
  try {
    if (!result.object || !result.snapshots?.length || result.id !== result.cid) throw new Error()
    const m = await incomingObject(result.object, carrier.node, bridge, result.snapshots)
    const matches = (signed: string[], requested: string[]) =>
      signed.length === requested.length &&
      requested.every(a => signed.includes(a.startsWith('p2p~') ? a.slice(4) : a))
    if (
      !m ||
      typeof m === 'string' ||
      m.core.kind !== LetterKind.FORWARD ||
      m.id !== result.id ||
      m.from !== bridge.author ||
      !equalBytes(m.core.salt, salt) ||
      m.core.subject !== input.subject ||
      m.core.body !== input.body ||
      !matches(m.to, input.to) ||
      !matches(m.cc, input.cc) ||
      !matchingQuotes(m, selection) ||
      !carrier.current() ||
      token !== carrier.node.binding ||
      !fits([m])
    )
      throw new Error()
    checkPath([m])
    await carrier.enqueue([m], dest)
    return { id: m.id, cid: m.cid, local: result.local, remote: result.remote }
  } catch (error) {
    throw new Error(
      'The instance accepted the forward, but this device could not confirm peer delivery. Check Sent before retrying.',
      { cause: error }
    )
  }
}
