import { sendChannelPost } from './hosted_slowmode'
import type { AccountSession } from './client/session'
// The store's poll actions and the `poll_updated` event, kept apart from store.ts.

import type { PollReq } from './api'

import { mergePoll } from './polls'
import { channelCan, messageServer, myTimeoutEnds } from './selectors'
import { draftSwitches } from './place/features'
import { isOff, offText, type Switches } from './features/switches'

import type { RChatState } from './store_types'
import type { Message, Poll, WsEvent } from './types'
import type { Cancel } from './clock'
import { preparePoll } from './p2p/polls'
import { ops } from './api/gen'
import { dmDelivery, dmLockOf } from './slices/e2ee'

// Where a new poll goes.
export type PollTarget =
  { kind: 'channel'; id: number } | { kind: 'dm'; id: number } | { kind: 'thread'; id: number }

export const pollDraftKey = (target: PollTarget) =>
  (target.kind === 'channel' ? 'c' : target.kind === 'dm' ? 'd' : 't') + target.id

export const pollTargetSwitches = (s: RChatState, target: PollTarget) =>
  draftSwitches(s, pollDraftKey(target))

export const pollStop = (switches: Switches) => {
  const value = switches.on('polls')
  if (!isOff(value)) return null
  return value.why === 'text_only' ? 'This channel only accepts text' : offText(value.key, value.at)
}

export const pollOpenHere = (s: RChatState, m: Message) =>
  draftSwitches(s, m.channel_id === null ? null : 'c' + m.channel_id).part('polls') !== null

// Whether a new poll in DM `id` goes out encrypted, or asks first.
export const dmPollSealed = (s: RChatState, id: number) => {
  const dm = s.dms.find(x => x.id === id)
  if (!dm) return false
  const out = dmDelivery(s, dm)
  return 'hold' in out || out.send === 'encrypted'
}

const NOT_SENT = 'Not sent'

export const managesPoll = (s: RChatState, m: Message) => {
  if (!s.me || s.guest || m.kind !== 'poll' || m.poll?.snapshot) return false
  const server = messageServer(s, m)
  if (myTimeoutEnds(s, server) !== null) return false
  if (m.author.username === s.me.username) return true
  return server !== null && channelCan(s, server, m.channel_id).manage
}

export interface PollsDeps {
  acct: AccountSession
  get: () => RChatState
  act: (fn: () => Promise<void>) => Promise<void>
  // Patches the message wherever the store holds it (lists, thread root).
  patch: (id: number, fn: (m: Message) => Message) => void
  find: (id: number) => Message | undefined
  errorText: (e: unknown) => string
}

// After a vote from another tab the poll is fetched once, this long after the last such vote.
// Live counts of after-vote polls reach voters in their own `poll_updated`, so updates never
// trigger a fetch.
export const POLL_FETCH_MS = 1000

export const pollsSlice = (d: PollsDeps) => {
  const { acct } = d
  const api = acct.api
  const { live, sessionMark } = acct.lifetime
  const { act, patch } = d
  const setPoll = (id: number, poll: Poll) =>
    patch(id, m => (m.kind === 'poll' ? { ...m, poll } : m))
  const waiting = new Map<number, Cancel>()
  const fetchSoon = (id: number) => {
    if (waiting.has(id)) return
    waiting.set(
      id,
      acct.time.after(POLL_FETCH_MS, () => {
        waiting.delete(id)
        const at = sessionMark()
        api.call(ops.get_poll, { path: { id } }).then(
          poll => {
            if (at === sessionMark()) setPoll(id, poll)
          },
          () => {}
        )
      })
    )
  }
  const run = (id: number, call: () => Promise<Poll>) =>
    act(async () => setPoll(id, await live(call())))

  // A poll in DM `id`, sealed when the DM's lock says so; a send that can't be encrypted asks.
  const dmPoll = async (id: number, req: PollReq): Promise<string | null> => {
    const s = d.get()
    const plain = async () => {
      await api.sendDmMessage(id, '', { poll: req })
      return null
    }
    const dm = s.dms.find(x => x.id === id)
    if (!dm) return plain()
    const out = dmDelivery(s, dm)
    if ('send' in out && out.send === 'plain') return plain()
    const sealed = async () => {
      const { question, def } = preparePoll(
        { ...req, anonymous: false, allow_add: false },
        acct.time.now()
      )
      await d
        .get()
        .e2eeSendDm(id, question, null, e2ee => api.sendDmMessage(id, '', { e2ee }), { poll: def })
      return null
    }
    if ('hold' in out) {
      const answer = await new Promise<'plain' | 'encrypted' | null>(done =>
        s.e2eeHold({
          dm: id,
          peer: dm.other.username,
          reason: out.hold,
          plain: () => done('plain'),
          encrypted: () => done('encrypted'),
          kept: () => done(null),
        })
      )
      return answer === 'plain' ? plain() : answer === 'encrypted' ? sealed() : NOT_SENT
    }
    if (!s.e2ee.modes.told && !dmLockOf(s, id).ever) {
      const go = await new Promise<boolean>(done =>
        s.e2eeIntro({ dm: id, send: () => done(true), kept: () => done(false) })
      )
      if (!go) return NOT_SENT
    }
    return sealed()
  }

  const actions = {
    createPoll: async (target: PollTarget, req: PollReq): Promise<string | null> => {
      const stopped = pollStop(pollTargetSwitches(d.get(), target))
      if (stopped) return stopped
      try {
        const opts = { poll: req }
        if (target.kind === 'dm') {
          const out = await dmPoll(target.id, req)
          if (out) return out
        } else
          await sendChannelPost(acct, (target.kind === 'channel' ? 'c' : 't') + target.id, () =>
            target.kind === 'channel'
              ? api.sendChannelMessage(target.id, '', opts)
              : api.sendThreadMessage(target.id, '', opts)
          )
        return null
      } catch (e) {
        return d.errorText(e)
      }
    },
    votePoll: (id: number, body: { options?: number[]; value?: number }) =>
      run(id, () => api.call(ops.vote, { path: { id }, body })),
    retractVote: (id: number) => run(id, () => api.call(ops.retract_vote, { path: { id } })),
    addPollOption: async (id: number, text: string, emoji: string | null) => {
      try {
        setPoll(id, await live(api.call(ops.add_option, { path: { id }, body: { text, emoji } })))
        return null
      } catch (e) {
        return d.errorText(e)
      }
    },
    closePoll: (id: number) => run(id, () => api.call(ops.close_poll, { path: { id } })),
    reopenPoll: (id: number) => run(id, () => api.call(ops.reopen_poll, { path: { id } })),
  }

  const onEvent = (ev: WsEvent): boolean => {
    if (ev.type === 'poll_voted') {
      if (ev.username === d.get().me?.username && d.find(ev.message_id)) fetchSoon(ev.message_id)
      return true
    }
    if (ev.type !== 'poll_updated') return false
    setPoll(ev.message_id, mergePoll(d.find(ev.message_id)?.poll, ev.poll))
    return true
  }

  // The refetches the ended session asked for are never sent.
  const forget = () => {
    for (const timer of waiting.values()) timer?.()
    waiting.clear()
  }

  return { actions, onEvent, forget }
}
