import { ask, sendTo } from '../asks'
import { canOf, p2pMask } from '../channel_perms'
import type { AccountSession } from '../client/session'
import { chatKey, threadKey } from '../p2p/app/store'
import { pollAtTime, pollVoters, sentChoices, type PollAction } from '../p2p/polls'
import { ballotBody } from '../polls'
import { managesPoll, pollOpenHere } from '../polls_store'
import { errorText } from '../slices/ctx'
import type { Message, Poll, PollVoter } from '../types'
import { roomSwitches } from './features'
import { constant, fromStore, type Live } from './live'
import type { P2pDm, P2pRoom } from './place'
import { shownOf } from './shown'

export interface PollOps {
  me: string | null
  peer: boolean
  optionsKey: string
  manage: Live<boolean>
  reopen: Live<boolean>
  readable: Live<boolean>
  at: (nowSec: number) => Poll | null
  vote: (picked: number[]) => Promise<string | null>
  retract: () => Promise<string | null>
  add: (text: string, emoji: string | null) => Promise<string | null>
  setOpen: (open: boolean) => Promise<string | null>
  voters: (
    option: number | null,
    cursor: string | null
  ) => Promise<{ items: PollVoter[]; next: string | null }>
}

export const hostedPoll = (account: AccountSession, m: Message): PollOps => {
  const { store } = account
  const ok = (p: Promise<void>) => p.then(() => null)
  return {
    me: store.getState().me?.username ?? null,
    peer: false,
    optionsKey: '',
    readable: constant(true),
    manage: fromStore(store, s => managesPoll(s, m)),
    reopen: fromStore(store, s => pollOpenHere(s, m)),
    at: () => m.poll ?? null,
    vote: picked =>
      m.poll
        ? ok(store.getState().votePoll(m.id, ballotBody(m.poll, picked)))
        : Promise.resolve('Poll not found'),
    retract: () => ok(store.getState().retractVote(m.id)),
    add: (text, emoji) => store.getState().addPollOption(m.id, text, emoji),
    setOpen: open =>
      ok(open ? store.getState().reopenPoll(m.id) : store.getState().closePoll(m.id)),
    voters: (option, cursor) => sendTo(account, ask.pollVoters(m.id, option, cursor)),
  }
}

export const peerPollOps = (place: P2pRoom | P2pDm, m: Message, event?: string): PollOps => {
  const { app, room } = place
  const { useP2p } = app
  const source = shownOf(place)
  const displayed = event ? source.get().message(event)?.poll : undefined
  const current = () => {
    if (!event || !app.isCurrent() || place.account.identities.viewed() !== app) return null
    const s = useP2p.getState()
    const chat = place.list === 'thread' ? s.thread : s.chat
    if (!chat || chat.room !== room || !s.me) return null
    const ch = chat.ch ?? null
    const server = ch ? s.servers[room] : null
    if (
      ch
        ? !server ||
          server.me !== 'join' ||
          server.readOnly ||
          server.upgraded ||
          server.awaitingAcl ||
          !app.peerVisible(s, room, ch)
        : s.contacts.find(
            c => c.ik === (s.rooms[room]?.peer ?? (s.chat?.room === room ? s.chat.peer : null))
          )?.state !== 'mutual'
    )
      return null
    const list = source.get()
    const row = list.message(event)
    if (!row?.poll || row.archived || row.removed || row.slowHidden || row.unavailable) return null
    return {
      s,
      ch,
      server,
      list,
      row,
      view: row.poll,
      key: 'root' in chat ? threadKey(chat) : chatKey(chat),
    }
  }
  const subscribe = (changed: () => void) => {
    const stops = [
      useP2p.subscribe(changed),
      place.account.store.subscribe(changed),
      place.account.identities.subscribe(changed),
    ]
    return () => stops.forEach(stop => stop())
  }
  const mayManage = () => {
    const here = current()
    if (
      !here ||
      here.s.elsewhere ||
      here.s.reader ||
      here.s.status === 'moved' ||
      here.s.movingAt !== null
    )
      return false
    const { s, server, ch, row } = here
    if (!server || !ch) return row.sender === s.me
    if ((server.timedOutUntil ?? 0) > place.account.time.now()) return false
    const mask = p2pMask(server, ch)
    if (mask === null) return false
    const can = canOf(mask)
    return (row.sender === s.me && can.send) || can.manage
  }
  const on = () => {
    const here = current()
    return (
      !!here &&
      roomSwitches(here.server, place.account.store.getState().settings, here.ch).part('polls') !==
        null
    )
  }
  const act = async (make: () => PollAction) => {
    try {
      const here = current()
      if (!here || !event) return 'Poll not found'
      await app.p2pDm.pollAction(here.key, event, make())
      return null
    } catch (error) {
      return errorText(error)
    }
  }
  return {
    peer: true,
    readable: {
      get: () => {
        const here = current()
        return (
          !!here && !!pollAtTime(here.view, Math.floor(place.account.time.now() / 1000)).results
        )
      },
      subscribe,
    },
    me: source.get().me,
    optionsKey: JSON.stringify(displayed?.keys ?? []),
    manage: { get: mayManage, subscribe },
    reopen: { get: on, subscribe },
    at: now => (displayed ? pollAtTime(displayed, now) : (m.poll ?? null)),
    vote: picked =>
      act(() => {
        if (!displayed) throw new Error('Poll not found')
        return { type: 'ballot', choices: sentChoices(displayed, picked) }
      }),
    retract: () => act(() => ({ type: 'ballot', choices: [] })),
    add: (text, emoji) => act(() => ({ type: 'poll_opt', text, ...(emoji ? { emoji } : {}) })),
    setOpen: open => act(() => ({ type: 'poll_state', open })),
    voters: async (option, cursor) => {
      const here = current()
      if (!here || !displayed) throw new Error('Votes are unavailable')
      let currentOption = option
      if (option !== null && displayed.poll.kind !== 'rating') {
        currentOption = here.view.keys.indexOf(displayed.keys[option - 1]) + 1
        if (!currentOption) throw new Error('This option is unavailable')
      }
      return pollVoters(
        { ...here.view, poll: pollAtTime(here.view, Math.floor(place.account.time.now() / 1000)) },
        currentOption,
        cursor,
        here.list.user
      )
    },
  }
}
