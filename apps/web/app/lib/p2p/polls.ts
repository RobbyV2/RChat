import { decode } from '../api/gen'
import { isRecord } from '../bytes'
import { sharedRules } from '../perms'
import { POLL_OPTIONS_MAX } from '../polls'
import { arr, bool, int, jsonOr, nullable, obj, opt, str, type Infer } from '../schema'
import type { Poll, PollReq, PollVoter, UserRef } from '../api/gen'
import { serverWire, type EventRecord } from './db'

const option = obj({ id: str(), text: str(), emoji: opt(str()) })
export const pollDefinition = obj({
  kind: decode.PollKind,
  options: arr(option, { max: POLL_OPTIONS_MAX }),
  anonymous: bool,
  results: decode.ShowResults,
  allow_change: bool,
  allow_add: bool,
  min: int(),
  max: int(),
  scale: opt(int()),
  closes_at: opt(int()),
})
const addedOption = obj({ text: str(), emoji: nullable(str()), folded: str() })
const prepared = obj({ question: str(), def: pollDefinition })
const invalid = obj({ error: str() })
export type PollDef = Infer<typeof pollDefinition>
export type PollChoice = { option: string; value: number }

export const PEER_POLL_PRIVACY = "In P2P servers, members' apps can see who voted."
export const DM_POLL_PRIVACY = 'In a P2P conversation, both people can see who voted.'

export function preparePoll(req: PollReq, signedMs: number) {
  if (req.anonymous) throw new Error('Anonymous polls are unavailable here')
  const raw = sharedRules().content_poll_prepare(JSON.stringify(req), Math.floor(signedMs / 1000))
  const result = jsonOr(raw, prepared, null)
  if (result) return result
  throw new Error(jsonOr(raw, invalid, null)?.error ?? 'Invalid poll')
}

export interface Voted {
  who: string
  at: number
  picked: number[]
  rows: number[][]
}

export interface PeerPoll {
  // A local change sorts after all accepted decisions the voter has already seen.
  latestMs: number
  // Superseded signed ballots can drop their payload on recipients. An older eligible header
  // without its payload is fetched if a late close or authority change could make it count.
  superseded: string[]
  missing: string[]
  poll: Poll
  // Each displayed number is local to these exact signed options. A submit carries their IDs.
  keys: string[]
  // The latest accepted vote of each voter in this copy, even when results are hidden.
  votes: Voted[]
}

export type PollAction =
  | { type: 'ballot'; choices: PollChoice[] }
  | { type: 'poll_opt'; text: string; emoji?: string }
  | { type: 'poll_state'; open: boolean }

const order = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)

export const pollWire = (r: EventRecord) => (r.layer ? serverWire(r) : r.wire)

export function sentChoices(p: PeerPoll, picked: number[]): PollChoice[] {
  if (p.poll.kind === 'rating') {
    if (
      picked.length !== 1 ||
      !Number.isInteger(picked[0]) ||
      picked[0] < 1 ||
      picked[0] > (p.poll.scale ?? 5)
    )
      throw new Error('Invalid vote')
    return [{ option: '0', value: picked[0] }]
  }
  return picked.map((id, i) => {
    const key = p.keys[id - 1]
    if (!key) throw new Error('This poll option is unavailable')
    return { option: key, value: p.poll.kind === 'ranked' ? i + 1 : 1 }
  })
}

// Responses from the shared poll engine use the same Poll schema as hosted messages.
const viewSchema = obj({
  keys: arr(str(), { max: POLL_OPTIONS_MAX }),
  latestMs: int(),
  superseded: arr(str()),
  missing: arr(str()),
  votes: arr(obj({ who: str(), at: int(), rows: arr(arr(int())), picked: arr(int()) })),
  poll: decode.Poll,
})
export const readPollView = (text: string | undefined): PeerPoll | undefined =>
  jsonOr(text ?? null, viewSchema, undefined)

function newOption(text: unknown, emoji: unknown) {
  if (
    typeof text !== 'string' ||
    (emoji !== null && emoji !== undefined && typeof emoji !== 'string')
  )
    return null
  return jsonOr(sharedRules().content_poll_option(text, emoji ?? undefined), addedOption, null)
}

// Fold only effects whose room authority has already been checked, in signed order. An old or
// malformed poll is still an ordinary message containing its question.
export function peerPoll(
  source: EventRecord,
  effects: readonly EventRecord[],
  me: string,
  nowMs: number
): PeerPoll | undefined {
  const wire = pollWire(source)
  const c = wire.c
  if (
    source.type !== 'msg' ||
    source.redacted ||
    source.unreadable ||
    !isRecord(c) ||
    c.fwd ||
    typeof c.body !== 'string' ||
    !isRecord(c.poll)
  )
    return
  // Project just the poll events. In particular, avoid copying files or unrelated
  // edits into the shared module. A compacted ballot retains its signed header.
  const events = effects.flatMap(e => {
    if (
      (e.redacted && !e.evicted) ||
      e.unreadable ||
      e.room !== source.room ||
      (e.type !== 'poll_state' && e.type !== 'poll_opt' && e.type !== 'ballot')
    )
      return []
    const w = pollWire(e)
    return [
      {
        id: e.id,
        type: e.type,
        sender: e.sender,
        ts: w.ev.ts,
        c: w.c,
        target: e.target,
        chan: e.chan,
        evicted: e.evicted,
      },
    ]
  })
  return readPollView(
    sharedRules().content_poll_peer(
      JSON.stringify({
        id: source.id,
        sender: source.sender,
        server: !!source.layer,
        sent: wire.ev.ts,
        question: c.body,
        def: c.poll,
        ch: c.ch,
        events,
        me,
        now: Math.floor(nowMs),
      })
    )
  )
}

// A deadline can pass while no new events arrive. The reader then sees the same tally as a
// freshly opened copy, including after-close results.
export function pollAtTime(view: PeerPoll, nowSec: number): Poll {
  const p = view.poll
  if (p.closed || p.closes_at === null || nowSec < p.closes_at) return p
  const rules = { kind: p.kind, min: p.min_choices, max: p.max_choices, scale: p.scale }
  return {
    ...p,
    closed: true,
    results:
      p.results ??
      jsonOr(
        sharedRules().content_poll_tally(
          JSON.stringify(rules),
          JSON.stringify(p.options.map(o => o.id)),
          JSON.stringify(view.votes.map(v => v.rows))
        ),
        decode.PollResults,
        null
      ),
  }
}

// This copy contains only the public result. Voting identities and choices never go in a forward.
export function pollSnapshot(poll: Poll): Poll {
  const visible = sharedRules().content_poll_results_visible(poll.show_results, poll.closed, false)
  return { ...poll, snapshot: true, mine: null, results: visible ? poll.results : null }
}

// A forwarded poll is a single immutable card. The wire decoder drops unknown properties,
// including voter lists, before a copy is forwarded again.
export function forwardedPoll(raw: unknown): Poll | null {
  const parsed = decode.Poll.parse(raw)
  if (!parsed.ok) return null
  const p = parsed.value
  if (
    !p.snapshot ||
    p.options.length > POLL_OPTIONS_MAX ||
    p.question.length > 600 ||
    p.options.some(o => o.text.length > 200) ||
    (p.kind === 'rating' && p.scale !== 5 && p.scale !== 10)
  )
    return null
  const r = p.results
  if (
    r &&
    (r.counts.length > POLL_OPTIONS_MAX ||
      r.rounds.length > POLL_OPTIONS_MAX ||
      r.distribution.length > 10 ||
      r.rounds.some(round => round.counts.length > POLL_OPTIONS_MAX))
  )
    return null
  return pollSnapshot(p)
}

export function pollVoters(
  p: PeerPoll,
  option: number | null,
  cursor: string | null,
  user: (id: string) => UserRef
) {
  if (!p.poll.results || p.poll.snapshot) throw new Error('Votes are unavailable')
  const after = cursor ? jsonOr(cursor, obj({ at: int(), who: str() }), null) : null
  if (cursor && !after) throw new Error('Invalid cursor')
  const entries = p.votes
    .filter(
      v =>
        (!after || v.at > after.at || (v.at === after.at && order(v.who, after.who) > 0)) &&
        (option === null ||
          (p.poll.kind === 'ranked' ? v.picked[0] === option : v.picked.includes(option)))
    )
    .sort((a, b) => a.at - b.at || order(a.who, b.who))
  const items: PollVoter[] = entries
    .slice(0, 50)
    .map(v => ({ user: user(v.who), voted_at: Math.floor(v.at / 1000) }))
  const last = entries[49]
  return {
    items,
    next: entries.length > 50 ? JSON.stringify({ at: last.at, who: last.who }) : null,
  }
}

// Validate an action against the currently readable poll immediately before signing.
export function checkPollAction(
  view: PeerPoll | undefined,
  action: PollAction,
  mayManage: boolean,
  signedMs?: number
) {
  if (!view || view.poll.snapshot) throw new Error('Poll not found')
  const p = view.poll
  if (action.type === 'poll_state') {
    if (!mayManage) throw new Error('Only the author or a moderator can do this')
    return
  }
  if (
    p.closed ||
    (signedMs !== undefined &&
      p.closes_at !== null &&
      p.closes_at !== undefined &&
      signedMs >= p.closes_at * 1000)
  )
    throw new Error('This poll is closed')
  if (action.type === 'poll_opt') {
    if (!p.allow_add) throw new Error('This poll does not allow more options')
    if (p.options.length >= POLL_OPTIONS_MAX) throw new Error('This poll has 20 options')
    const item = newOption(action.text, action.emoji)
    if (!item) throw new Error('Enter a valid poll option')
    if (p.options.some(o => newOption(o.text, o.emoji)?.folded === item.folded))
      throw new Error('Options must be different')
    return
  }
  if (!p.allow_change && (p.mine || !action.choices.length))
    throw new Error(p.mine ? 'You already voted' : 'Votes in this poll cannot be changed')
  const rules = { kind: p.kind, min: p.min_choices, max: p.max_choices, scale: p.scale }
  if (
    !sharedRules().content_poll_ballot(
      JSON.stringify(rules),
      JSON.stringify(view.keys),
      JSON.stringify(action.choices)
    )
  )
    throw new Error('Invalid vote')
}

export const effectBody = (action: PollAction) => {
  if (action.type === 'ballot') return { choices: action.choices }
  if (action.type === 'poll_state') return { open: action.open }
  return { text: action.text.trim(), ...(action.emoji ? { emoji: action.emoji } : {}) }
}
