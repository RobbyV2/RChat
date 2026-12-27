import { checkAttachments, letterFile } from '../../letters/attachments'
import type { Attachment } from '../content'
import type { P2pDatabase } from '../db'
import type { Dms } from '../dm'
import { hashFile } from '../files'
import type { P2pNode } from '../node'
import { isContact, LIFETIME } from './store'

export interface LetterFiles {
  dms: Dms
  enabled: () => boolean
  keepDetails: () => boolean
  autoMax: () => number
}

export async function prepare(
  files: File[],
  io: LetterFiles | undefined,
  current: () => boolean,
  staged: Set<string>
) {
  const out: Attachment[] = []
  if (!files.length) return out
  if (!io?.enabled()) throw new Error('P2P attachments are turned off.')
  checkAttachments(files)
  for (const file of files) {
    const { file: cleaned, mime } = await letterFile(file, io.keepDetails())
    const hashed = await hashFile(cleaned)
    if (!current() || !io.enabled()) throw new Error('P2P attachments are unavailable.')
    // A later file, signature or database write may fail. Only this send's
    // new files are eligible for rollback, and only while unreferenced.
    if (!(await io.dms.blobs.record(hashed.h))) staged.add(hashed.h)
    await io.dms.blobs.putOwn(cleaned, hashed)
    if (!(await io.dms.blobs.record(hashed.h))?.done)
      throw new Error('Could not save the attachment on this device.')
    out.push({
      h: hashed.h,
      blocks: hashed.blocks.length,
      size: hashed.size,
      name: cleaned.name,
      mime,
    })
  }
  return out
}

// The encrypted bulk pipe checks authorization on every fetch. A matching
// digest somewhere in the mailbox is insufficient. Only an envelope for
// this contact grants access to that message's path.
export function fileGate(
  db: P2pDatabase,
  node: P2pNode,
  now: () => number,
  carrier: () => string | undefined
) {
  return {
    async entitled(peer: string, h: string) {
      if (!isContact(node.contact(peer))) return false
      const rows = await db.getAllFromIndex('letters_outbox', 'file', h)
      if (!isContact(node.contact(peer)) || node.moved) return false
      const at = now()
      return rows.some(r => {
        if (r.owner !== node.ik || r.peer !== peer) return false
        if (r.status !== 'sent' && r.status !== 'waiting') return false
        // A pending delivery can expire before the next outbox sweep.
        if ((r.carrier || r.status === 'waiting') && r.created + LIFETIME <= at) return false
        return (
          !r.carrier ||
          (!!node.binding && !r.pass && r.carrier === carrier() && r.carrier === node.badge?.sub)
        )
      })
    },
    async holders(h: string) {
      const rows = await db.getAllFromIndex('letters_box', 'file', h)
      return rows.flatMap(r =>
        r.owner === node.ik && r.source && isContact(node.contact(r.source)) ? [r.source] : []
      )
    },
  }
}
