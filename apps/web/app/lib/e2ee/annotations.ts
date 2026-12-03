// Edits, reactions, votes and poll closes of encrypted messages: each is an annotation sealed
// for its message, opened on each device and counted here.
import type { Annotation, Message, Reaction } from '../api/gen'
import { unb64u } from './bytes'
import { innerOf, type ContentDeps, type InnerFrom } from './content'
import { cleanText, decodeEnvelope, type AadFields, type Inner, type Row } from './envelope'
import type { SealedVote } from './polls'

export type NoteKind = 'edit' | 'react' | 'vote' | 'poll_close'

export const NOTE_ROW: Record<NoteKind, Row> = { edit: 2, react: 3, vote: 4, poll_close: 5 }

export const noteKind = (k: string): NoteKind | null =>
  k === 'edit' || k === 'react' || k === 'vote' || k === 'poll_close' ? k : null

// An annotation as this device holds it: opened, or why it counts for nothing.
export interface Note {
  id: number
  kind: NoteKind
  author: string
  // When the server took it, in seconds.
  at: number
  inner: Inner | null
}

export type NoteBody =
  | { kind: 'edit'; text: string }
  | { kind: 'react'; emoji: string }
  | { kind: 'vote'; choices: { option: string; value: number }[] }
  | { kind: 'poll_close' }

const EMOJI_MAX = 64

// The inner payload of a new annotation.
export const noteInner = (o: InnerFrom, body: NoteBody): Inner => {
  switch (body.kind) {
    case 'edit':
      return innerOf('edit', o, { text: cleanText(body.text), mentions: [] })
    case 'react':
      return innerOf('react', o, { emoji: body.emoji })
    case 'vote':
      return innerOf('vote', o, { choices: body.choices })
    case 'poll_close':
      return innerOf('poll_close', o, {})
  }
}

// Opens annotation `a` of the encrypted DM message `m`. A note whose content doesn't open,
// doesn't verify, names another sender or another kind keeps no inner payload.
export async function openNote(m: Message, a: Annotation, d: ContentDeps): Promise<Note | null> {
  const kind = noteKind(a.kind)
  const e = m.e2ee
  if (!kind || !e || m.dm_id === null) return null
  const note = { id: a.id, kind, author: a.author, at: a.created_at, inner: null }
  const bytes = unb64u(a.env)
  const header = bytes && decodeEnvelope(bytes)
  if (!header) return note
  const pub = await d.signerOf(a.author, a.device)
  if (!pub) return note
  const f: AadFields = {
    group: a.group,
    epoch: a.epoch,
    leaf: a.sender_leaf,
    timer: e.timer,
    window: header.window,
    row: NOTE_ROW[kind],
    scope: `d:${m.dm_id}`,
    threadRoot: 0,
    target: m.id,
  }
  const o = await d.open(f, a.env, a.frank, { pub, username: a.author, device: a.device })
  if (!o.ok && o.reason === 'missing_epoch') throw new MissingEpoch()
  return o.ok && o.inner.k === kind ? { ...note, inner: o.inner } : note
}

export class MissingEpoch extends Error {
  constructor() {
    super('missing_epoch')
  }
}

export interface SealedView {
  // The newest edit's text, when the message was edited.
  text: string | null
  reactions: Reaction[]
  // Who reacted with each emoji, oldest first.
  reactors: Record<string, string[]>
  // Your own reactions, by emoji: the annotation that holds each.
  mine: Record<string, number>
  votes: SealedVote[]
  // Your own vote's annotation.
  myVote: number | null
  // The poll author's close.
  closedBy: number | null
}

const emojiOf = (i: Inner) =>
  typeof i.emoji === 'string' && i.emoji.length > 0 && i.emoji.length <= EMOJI_MAX ? i.emoji : null

// What the opened notes of a message by `author` show to `me`. Only the author's edits and
// poll closes count; each voter's newest vote counts.
export const view = (author: string, notes: readonly Note[], me: string | null): SealedView => {
  const out: SealedView = {
    text: null,
    reactions: [],
    reactors: {},
    mine: {},
    votes: [],
    myVote: null,
    closedBy: null,
  }
  const sorted = [...notes].sort((a, b) => a.id - b.id)
  const firstAt: Record<string, number> = {}
  const votes = new Map<string, { note: Note; v: SealedVote }>()
  for (const n of sorted) {
    const i = n.inner
    if (!i) continue
    switch (n.kind) {
      case 'edit':
        if (n.author === author && typeof i.text === 'string') out.text = i.text
        break
      case 'react': {
        const emoji = emojiOf(i)
        if (!emoji) break
        const who = (out.reactors[emoji] ??= [])
        if (!who.includes(n.author)) who.push(n.author)
        firstAt[emoji] ??= n.at
        if (n.author === me) out.mine[emoji] ??= n.id
        break
      }
      case 'vote':
        votes.set(n.author, {
          note: n,
          v: { id: n.id, who: n.author, at: n.at * 1000, choices: i.choices },
        })
        break
      case 'poll_close':
        if (n.author === author && out.closedBy === null) out.closedBy = n.id
        break
    }
  }
  out.votes = [...votes.values()].map(x => x.v)
  out.myVote = (me !== null && votes.get(me)?.note.id) || null
  out.reactions = Object.entries(out.reactors)
    .map(([emoji, who]) => ({
      emoji,
      count: who.length,
      first_at: firstAt[emoji],
      me: me !== null && who.includes(me),
    }))
    .sort((a, b) => a.first_at - b.first_at)
  return out
}
