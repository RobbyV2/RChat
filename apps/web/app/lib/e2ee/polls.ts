// Polls inside encrypted messages: the definition travels in the message and each vote is an
// encrypted annotation, so every device counts the votes it opened, with the same rules as
// every other poll.
import { decode, type PollResults } from '../api/gen'
import { sharedRules } from '../perms'
import {
  checkedRows,
  pollDefinition,
  type PeerPoll,
  type PollChoice,
  type PollDef,
  type Voted,
} from '../p2p/polls'
import { jsonOr } from '../schema'

export const SEALED_POLL_PRIVACY = 'In an encrypted conversation, both people can see who voted.'

const rulesOf = (def: PollDef) =>
  JSON.stringify({ kind: def.kind, min: def.min, max: def.max, scale: def.scale ?? null })

const optionIds = (def: PollDef) => def.options.map((_, i) => i + 1)

const countOf = (def: PollDef, rows: number[][][]) =>
  jsonOr(
    sharedRules().content_poll_tally(
      rulesOf(def),
      JSON.stringify(optionIds(def)),
      JSON.stringify(rows)
    ),
    decode.PollResults,
    null
  )

// The results of `votes` (each voter's choices) under `def`; ballots the poll doesn't take
// count for nothing.
export const tally = (def: PollDef, votes: Map<string, PollChoice[]>): PollResults | null => {
  const keys = def.options.map(o => o.id)
  const rules = rulesOf(def)
  const rows = [...votes.values()].flatMap(c => {
    const r = checkedRows(c, def, keys, rules)
    return r && r.length ? [r] : []
  })
  return countOf(def, rows)
}

// A vote as a device opened it: its annotation, who cast it, when the server took it (ms) and
// its choices.
export interface SealedVote {
  id: number
  who: string
  at: number
  choices: unknown
}

// The poll of an encrypted message with question `question` and definition `def`, sent at
// `sentMs`, from each voter's newest vote; votes the server took after the poll's close
// (`closedBy`, the close's annotation) or after its deadline count for nothing. Undefined when
// the definition isn't one.
export function sealedPoll(o: {
  question: string
  def: unknown
  sentMs: number
  votes: SealedVote[]
  closedBy: number | null
  me: string
  nowMs: number
}): PeerPoll | undefined {
  const raw = sharedRules().content_poll_def(
    o.question,
    JSON.stringify(o.def),
    Math.floor(o.sentMs / 1000)
  )
  const def = jsonOr(raw, pollDefinition, null)
  if (!def) return
  const keys = def.options.map(x => x.id)
  const rules = rulesOf(def)
  const deadline = def.closes_at ?? null
  const counted = (v: SealedVote) =>
    (o.closedBy === null || v.id < o.closedBy) && (deadline === null || v.at < deadline * 1000)
  const newest = new Map<string, SealedVote>()
  for (const v of o.votes)
    if (counted(v) && (newest.get(v.who)?.id ?? -1) < v.id) newest.set(v.who, v)
  const votes: Voted[] = [...newest.values()].flatMap(v => {
    const rows = checkedRows(v.choices, def, keys, rules)
    if (!rows || !rows.length) return []
    const picked = rows.map(([id, value]) => (def.kind === 'rating' ? value : id))
    return [{ who: v.who, at: v.at, rows, picked }]
  })
  const mine = votes.find(v => v.who === o.me)?.picked ?? null
  const closed = o.closedBy !== null || (deadline !== null && o.nowMs >= deadline * 1000)
  const shown = sharedRules().content_poll_results_visible(def.results, closed, mine !== null)
  const options = def.options.map((x, i) => ({ id: i + 1, text: x.text, emoji: x.emoji ?? null }))
  return {
    keys,
    latestMs: Math.max(o.sentMs, ...votes.map(v => v.at)),
    superseded: [],
    missing: [],
    votes,
    poll: {
      kind: def.kind,
      question: o.question,
      options,
      closed,
      closes_at: deadline,
      results: shown
        ? countOf(
            def,
            votes.map(v => v.rows)
          )
        : null,
      voters: votes.length,
      mine,
      show_results: def.results,
      allow_change: def.allow_change,
      allow_add: false,
      min_choices: def.min,
      max_choices: def.max,
      anonymous: def.anonymous,
      scale: def.scale ?? null,
      snapshot: false,
    },
  }
}
