// Polls inside encrypted messages: the definition travels in the message and each vote is an
// encrypted annotation, so every device counts the votes it opened, with the same rules as
// every other poll.
import { decode, type PollResults } from '../api/gen'
import { sharedRules } from '../perms'
import { readPollView, type PeerPoll, type PollChoice, type PollDef } from '../p2p/polls'
import { jsonOr } from '../schema'

export const SEALED_POLL_PRIVACY = 'In an encrypted conversation, both people can see who voted.'

export const tally = (def: PollDef, votes: Map<string, PollChoice[]>): PollResults | null =>
  jsonOr(
    sharedRules().content_poll_count(JSON.stringify(def), JSON.stringify([...votes.values()])),
    decode.PollResults,
    null
  )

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
  return readPollView(
    sharedRules().content_poll_sealed(JSON.stringify({ ...o, nowMs: Math.floor(o.nowMs) }))
  )
}
