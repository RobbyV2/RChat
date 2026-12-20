import { isRecord } from '../bytes'
import { EMPTY_LEFT, sentBody, shownBody, shownEmbeds, wireEmbed } from '../rich_embeds'
import type { RichEmbed } from '../types'
import { answer, core } from './core_load'

// Equal cards are individually addressable. Only the hash and occurrence enter the signed removal.
const projection = (cards: readonly RichEmbed[], removed: readonly string[] = [], other = true) =>
  answer<{ keys: string[]; keep: number[] }>(
    core().visibleEmbeds(
      JSON.stringify(cards.map(c => wireEmbed(c))),
      JSON.stringify(removed),
      other
    )
  )
const keysOf = (cards: readonly RichEmbed[]) => projection(cards).keys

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
  const text = shownBody(body, emb)
  const { keys, keep } = projection(emb, [...removed], !!text.trim() || hasFile)
  if (keep.length === emb.length) return { body, emb, ...edited }
  const visible = keep.map(i => emb[i])
  return {
    body: sentBody(text, visible),
    emb: visible,
    embedKeys: keep.map(i => keys[i]),
  }
}
