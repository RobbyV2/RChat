import { FOLLOWS_INBOX, INSTANCE_INBOX, P2P_INBOX, compareEntries, type InboxEntry } from '../inbox'
import { previewParts } from '../invite'
import type { InboxFilter } from '../types'
import { isolatedFolder, type Folder, type Order, type Preferences, type Rule } from './prefs'
import { fold, isJob, parseRule, type Condition, type JobAction, type Program } from './program'

export type Compiled = Rule & { program: Program }
export type Effect = { rule: Compiled; action: JobAction }
export type Box = Folder | 'starred' | 'all'
export interface Filter {
  search: string
  kind: InboxFilter | null
  source: 'hosted' | 'peer' | null
  // Never sent as a query. Includes the identity, so matching room names do not mix.
  place: string | null
  sender: string | null
}
export const clearFilter = (): Filter => ({
  search: '',
  kind: null,
  source: null,
  place: null,
  sender: null,
})

const prepare = (program: Program): Program => ({
  ...program,
  conditions: program.conditions.map(c => ({ ...c, values: c.values.map(fold) })),
})

export const compile = (rules: Rule[]): Compiled[] =>
  rules.flatMap(rule => {
    const parsed = parseRule(rule.code)
    if (!parsed.ok) throw new Error('Invalid inbox rule')
    return rule.enabled ? [{ ...rule, program: prepare(parsed.program) }] : []
  })

export const isPeer = (e: Pick<InboxEntry, 'adapter'>) =>
  e.adapter === P2P_INBOX || e.adapter.startsWith(P2P_INBOX + ':')
export const direct = (e: InboxEntry) =>
  e.where.kind === 'dm' || (isPeer(e) && e.where.kind === 'other')
// The two hosted feeds share one sender and server namespace.
const identity = (e: InboxEntry) => (e.adapter === FOLLOWS_INBOX ? INSTANCE_INBOX : e.adapter)
// An in-memory filter compares account identifiers, never display names.
export const senderKey = (e: InboxEntry) =>
  JSON.stringify([identity(e), e.peerSender ?? e.actor.username])
export const placeKey = (e: InboxEntry) =>
  e.where.kind === 'channel'
    ? JSON.stringify([identity(e), e.where.server])
    : direct(e)
      ? 'dm'
      : 'friends'

const hasUrl = /\b(?:https?:\/\/|www\.)\S+/giu

// Reduce to plain visible fields once, before running any user conditions. In particular, peer
// usernames are keys, and neither sealed records nor the underlying source objects are searchable.
export function factsOf(e: InboxEntry) {
  const channel = e.where.kind === 'channel' ? e.where : null
  const text = fold(
    previewParts(e.content?.slice(0, 2048) ?? '', true)
      .map(p => (p.spoiler ? ' ' : p.text))
      .join('')
  )
  const links = text.match(hasUrl)?.length ?? 0
  const file = !e.mediaSpoiler && e.media ? fold(e.media.slice(0, 256)) : ''
  const sender = fold(e.actor.display_name?.slice(0, 256) ?? '')
  const username = isPeer(e) ? '' : fold(e.actor.username)
  const server = channel ? fold(channel.serverName) : ''
  const name = channel ? fold(channel.channel) : ''
  return {
    kind: e.kind,
    source: isPeer(e) ? 'peer' : 'hosted',
    place:
      e.inThread || channel?.thread ? 'thread' : channel ? 'channel' : direct(e) ? 'dm' : 'friends',
    status: e.unread ? 'unread' : 'read',
    sender,
    username,
    peer: e.peerSender ?? '',
    server,
    channel: name,
    text,
    links,
    has: [
      links ? 'link' : '',
      file ? 'file' : '',
      e.role ? 'role' : '',
      e.emoji ? 'emoji' : '',
    ].filter(Boolean),
    search: [sender, username, server, name, text, file, e.kind, e.emoji, fold(e.role ?? '')].join(
      ' '
    ),
  }
}
export type Facts = ReturnType<typeof factsOf>

function satisfiesCondition(facts: Facts, c: Condition) {
  const found = c.values.some(v => {
    if (c.field === 'text') return facts.text.includes(v)
    if (c.field === 'starts') return facts.text.startsWith(v)
    if (c.field === 'has') return facts.has.includes(v)
    return facts[c.field] === v
  })
  return c.not ? !found : found
}

const testProgram = (facts: Facts, program: Program) =>
  program.match === 'all'
    ? program.conditions.every(c => satisfiesCondition(facts, c))
    : program.conditions.some(c => satisfiesCondition(facts, c))

export const matches = (facts: Facts, program: Program) => testProgram(facts, prepare(program))

export interface Letter {
  entry: InboxEntry
  facts: Facts | null
  folder: Folder
  star: boolean
  manual: boolean
  reason: string | null
  effects: Effect[]
  applied: string[]
}

// A short burst from one sender in one conversation. Work from oldest to newest regardless of
// the selected sort. Keep the first two and quarantine only subsequent copies in the window.
function suspicious(e: InboxEntry, facts: Facts, repeats: Map<string, number[]>) {
  if (e.kind === 'reaction' || !facts.text) return null
  if (facts.links >= 5) return 'Many links'
  if (facts.text.length < 12 && !facts.links) return null
  const key = JSON.stringify([e.adapter, e.actor.username, e.conversation, facts.text])
  const last = repeats.get(key) ?? []
  repeats.set(key, [...last.slice(-1), e.created_at])
  return last.length === 2 && e.created_at - last[0] <= 60 ? 'Repeated messages' : null
}

export function classify(
  entries: readonly InboxEntry[],
  prefs: Preferences,
  visible: (entry: InboxEntry) => boolean,
  rules = compile(prefs.rules)
): Letter[] {
  const marks = new Map(prefs.marks.map(m => [m.key, m]))
  const repeats = new Map<string, number[]>()
  return [...entries]
    .sort((a, b) => compareEntries(b, a))
    .map(entry => {
      const facts = visible(entry) ? factsOf(entry) : null
      const spam = facts && prefs.antispam ? suspicious(entry, facts, repeats) : null
      let quarantined = !!spam
      let folder: Folder = spam ? 'spam' : 'inbox'
      let reason = spam
      let star = false
      const effects: Effect[] = []
      const applied: string[] = []
      if (facts) {
        apply: for (const rule of rules) {
          if (!testProgram(facts, rule.program)) continue
          applied.push(rule.id)
          for (const action of rule.program.actions) {
            if (action.kind === 'stop') break apply
            if (action.kind === 'star') star = true
            else if (isJob(action)) effects.push({ rule, action })
            else if (action.kind === 'keep' || folder !== 'spam') {
              if (action.kind === 'spam') quarantined = true
              reason = rule.name
              folder =
                action.kind === 'file'
                  ? `folder:${action.value}`
                  : action.kind === 'keep'
                    ? 'inbox'
                    : action.kind === 'spam'
                      ? 'spam'
                      : 'archive'
            }
          }
        }
      }
      const mark = marks.get(entry.key)
      if (mark?.folder) {
        folder = mark.folder
        reason = null
      }
      return {
        entry,
        facts,
        folder,
        star: mark?.star ?? star,
        manual: !!mark?.folder,
        reason,
        applied,
        effects:
          quarantined || isolatedFolder(folder) || entry.expiresAtMs !== undefined ? [] : effects,
      }
    })
    .reverse()
}

export function foldersOf(prefs: Preferences) {
  const folders = new Set<Folder>()
  for (const rule of prefs.rules) {
    const parsed = parseRule(rule.code)
    if (parsed.ok)
      for (const action of parsed.program.actions)
        if (action.kind === 'file') folders.add(`folder:${action.value}`)
  }
  for (const mark of prefs.marks) if (mark.folder?.startsWith('folder:')) folders.add(mark.folder)
  return [...folders].sort()
}

export function inBox(letter: Letter, box: Box) {
  if (box === 'all') return letter.folder !== 'trash'
  if (box === 'starred') return letter.star && !isolatedFolder(letter.folder)
  return letter.folder === box
}

function kindOf(e: InboxEntry): InboxFilter {
  if (e.kind === 'friend_request' || e.kind === 'friend_accept') return 'friends'
  if (e.kind === 'following') return 'following'
  if (e.kind.startsWith('event_')) return 'events'
  if (e.kind === 'reaction') return 'reactions'
  if (e.kind === 'reply') return 'replies'
  return 'mentions'
}

export function select(letters: Letter[], box: Box, filter: Filter, order: Order) {
  const words = fold(filter.search.slice(0, 256)).split(' ').filter(Boolean)
  return letters
    .filter(letter => {
      const { entry: e, facts } = letter
      return (
        inBox(letter, box) &&
        (!words.length || letter.folder !== 'spam' || box === 'spam') &&
        (!filter.kind || filter.kind === kindOf(e)) &&
        (!filter.source || filter.source === (isPeer(e) ? 'peer' : 'hosted')) &&
        (!filter.place || filter.place === placeKey(e)) &&
        (!filter.sender || filter.sender === senderKey(e)) &&
        words.every(w => facts?.search.includes(w))
      )
    })
    .sort((a, b) => {
      const when = compareEntries(a.entry, b.entry)
      if (order === 'oldest') return -when
      if (order === 'sender')
        return (a.facts?.sender ?? '').localeCompare(b.facts?.sender ?? '') || when
      if (order === 'priority') return Number(b.star) - Number(a.star) || when
      return when
    })
}
