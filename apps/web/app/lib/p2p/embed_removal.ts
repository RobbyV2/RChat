import { isRecord } from '../bytes'
import { EMPTY_LEFT, sentBody, shownBody, shownEmbeds, wireEmbed } from '../rich_embeds'
import type { RichEmbed } from '../types'
import { contentHash } from './content'

// Equal cards are individually addressable. Only the hash and occurrence enter the signed removal.
const keysOf = (cards: readonly RichEmbed[]) => {
  const copies = new Map<string, number>()
  return cards.map(card => {
    const key = contentHash({ ...wireEmbed(card) })
    const copy = copies.get(key) ?? 0
    copies.set(key, copy + 1)
    return contentHash({ key, copy })
  })
}

export interface PeerEmbeds {
  emb?: RichEmbed[]
  // The visible keys when some occurrences were removed.
  embedKeys?: string[]
  // Only an edit that explicitly set embeds needs to carry them into the next text edit.
  editedEmbeds?: RichEmbed[]
}

export const removalKey = (m: PeerEmbeds, index: number) =>
  (m.embedKeys ?? keysOf(m.emb ?? []))[index]

export const removalProblem = (
  m: PeerEmbeds & { body: string; att: readonly unknown[] },
  key: string
) =>
  !(m.embedKeys ?? keysOf(m.emb ?? [])).includes(key)
    ? 'Embed not found'
    : m.emb?.length === 1 && !shownBody(m.body, m.emb).trim() && !m.att.length
      ? EMPTY_LEFT
      : null

export function visibleCards(
  body: string,
  msg: unknown,
  edit: unknown,
  removed: ReadonlySet<string>,
  hasFile: boolean
): PeerEmbeds & { body: string } {
  const emb = shownEmbeds(msg, edit)
  const edited = isRecord(edit) && Object.hasOwn(edit, 'emb') ? { editedEmbeds: emb } : {}
  if (!emb.length || !removed.size) return { body, emb, ...edited }
  const keys = keysOf(emb)
  const keep = keys.flatMap((key, i) => (removed.has(key) ? [] : [i]))
  if (keep.length === emb.length) return { body, emb, ...edited }
  const text = shownBody(body, emb)
  // Concurrent removals can each see another card. Every copy then keeps the same last card.
  if (!keep.length && !text.trim() && !hasFile) keep.push(emb.length - 1)
  const visible = keep.map(i => emb[i])
  return {
    body: sentBody(text, visible),
    emb: visible,
    embedKeys: keep.map(i => keys[i]),
  }
}
