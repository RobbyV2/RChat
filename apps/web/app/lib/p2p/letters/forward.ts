// Only the selection's ids and file choice are instructions. A preview is
// never trusted as the source of a signed snapshot.
import { fromBinary } from '@bufbuild/protobuf'
import { LetterObjectSchema } from '../../fed/gen/rchat/fed/v1/letters_pb'
import type { ForwardSelection } from '../../letters/forward'
import { checkAttachments } from '../../letters/attachments'
import type { MixedBridge } from '../../letters/mixed_auth'
import type { P2pDatabase } from '../db'
import { fromB64u } from '../canonical'
import { hashBlob } from '../hashing'
import type { P2pNode } from '../node'
import type { LetterFiles } from './files'
import { incomingObject, isAccount, type SignedMessage } from './objects'
import { MAX_SNAPSHOTS } from './snapshots'
import { heldPath, withheld } from './store'

const unavailable = () => new Error('This selection is no longer available to forward.')

async function held(
  db: P2pDatabase,
  owner: string,
  cid: string,
  ids: string[],
  node: P2pNode,
  files: boolean
) {
  const thread = await db.get('letters_threads', [owner, cid])
  if (!thread?.count || thread.request || thread.folder === 'requests' || thread.folder === 'trash')
    throw unavailable()
  const path = await heldPath(db, owner, ids[ids.length - 1])
  const selected: SignedMessage[] = []
  for (const m of path) {
    if (m.id !== ids[selected.length]) continue
    if (m.cid !== cid || withheld(node.contact(m.from)) || m.core.sealed.length || m.core.kc.length)
      throw unavailable()
    if (files && m.core.files.length) {
      const copy = await db.get('letters_box', [owner, m.id])
      if (!copy || !m.files.every(f => copy.files.includes(f.h))) throw unavailable()
    }
    selected.push(m)
  }
  if (selected.length !== ids.length) throw unavailable()
  return selected
}

export async function selectedSources(
  db: P2pDatabase,
  owner: string,
  node: P2pNode,
  selection: ForwardSelection,
  bridge: MixedBridge | undefined,
  io: LetterFiles | undefined,
  current: () => boolean,
  toAccounts: boolean
) {
  const { cid } = selection
  const includeFiles = selection.includeFiles === true
  const ids = selection.quotes.map(q => q.source)
  if (!ids.length || ids.length > MAX_SNAPSHOTS || new Set(ids).size !== ids.length)
    throw unavailable()
  const sources = await held(db, owner, cid, ids, node, includeFiles)
  const attachments = includeFiles
    ? sources.filter(m => m.core.files.length).flatMap(m => m.files)
    : []
  checkAttachments(attachments)
  for (const m of sources) {
    if (!current()) throw unavailable()
    // A badge can disclose the new forwarder's identity, never an unrelated
    // author's peer-only key to an account service for the first time.
    if (
      toAccounts &&
      m.from !== owner &&
      !isAccount(m.from) &&
      !fromBinary(LetterObjectSchema, fromB64u(m.wire)).binding
    )
      throw new Error(
        'A peer-only author cannot be shared with accounts. Choose only P2P contacts.'
      )
    const verified = await incomingObject(m.wire, node, bridge, m.snapshots)
    if (!verified || typeof verified === 'string' || verified.id !== m.id) throw unavailable()
  }
  let waiting = false
  for (const f of attachments) {
    if (!current() || !io?.enabled()) throw new Error('P2P attachments are turned off.')
    const file = await io.dms.blobs.file(f.h)
    if (!file) {
      await io.dms.blobs.download(f)
      waiting = true
    } else if (file.size !== f.size || (await hashBlob(file)).h !== f.h) {
      throw new Error('A selected attachment could not be verified.')
    }
  }
  if (waiting)
    throw new Error('Waiting for the selected files. Send again when they finish downloading.')
  const recheck = async () => {
    if (!current() || (attachments.length && !io?.enabled())) throw unavailable()
    const fresh = await held(db, owner, cid, ids, node, includeFiles)
    if (!current() || fresh.some((m, i) => m.wire !== sources[i].wire)) throw unavailable()
  }
  return { sources, includeFiles, recheck }
}
