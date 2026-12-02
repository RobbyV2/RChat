import { bit, hasBit } from '../perms'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import { defineFeature, featureAt, isUnsupported, notInDms } from './feature'
import { derived, fromStore, type Live } from './live'
import { roles } from './roles'

// What new members read of what was said before they joined: all of it, or nothing but what
// they wrote themselves.
export type HistoryChoice = 'shared' | 'joined'

export interface HistoryState {
  ready: boolean
  choice: HistoryChoice
  // Why the reader can't change it; null when they can.
  locked: string | null
  // What the place adds under the choices.
  note: string
}

export interface History {
  state: Live<HistoryState>
  set: (choice: HistoryChoice) => void
}

export const HISTORY_CHOICES: readonly { value: HistoryChoice; label: string; hint: string }[] = [
  { value: 'shared', label: 'Everything', hint: 'New members read earlier messages.' },
  {
    value: 'joined',
    label: 'From when they joined',
    hint: 'New members read what came after they joined, and their own messages.',
  },
]

const HOSTED_NOTE = 'A role or a channel can still give Read history to its members.'
const P2P_NOTE =
  'Members keep to this. Anyone who is in the server can still pass on what they can read.'
const NEEDS_SERVER = 'Needs the Manage server permission'

const WAITING: HistoryState = { ready: false, choice: 'shared', locked: null, note: '' }

// The @everyone mask with Read history as `choice` says.
export const everyoneFor = (bits: bigint, choice: HistoryChoice) => {
  const read = bit('ReadHistory')
  return choice === 'shared' ? bits | read : bits & ~read
}

export const choiceOf = (everyone: bigint): HistoryChoice =>
  hasBit(everyone, bit('ReadHistory')) ? 'shared' : 'joined'

// History for new members, in a server's settings.
export const history = defineFeature<History>('history', {
  hostedServer: place => {
    const everyone = featureAt(roles, place)
    if (isUnsupported(everyone)) return everyone
    return {
      state: derived(everyone.state, (s): HistoryState => {
        if (!s.ready || s.everyone === null) return WAITING
        const choice = choiceOf(s.everyone.bits)
        const other = choice === 'shared' ? 'joined' : 'shared'
        return {
          ready: true,
          choice,
          locked: s.everyone.locked ?? everyone.blockOf(null, everyoneFor(s.everyone.bits, other)),
          note: HOSTED_NOTE,
        }
      }),
      set: choice => {
        const now = everyone.state.get().everyone
        if (now === null) return
        const next = everyoneFor(now.bits, choice)
        if (next !== now.bits) everyone.setBits(null, next)
      },
    }
  },
  p2pRoom: place => {
    const { useP2p, p2pServer } = place.app
    return {
      state: fromStore(
        useP2p,
        (s): HistoryState => {
          const v = s.servers[place.room]
          return v
            ? {
                ready: true,
                choice: v.history,
                locked: viewCan(v, P.ManageServer) ? null : NEEDS_SERVER,
                note: P2P_NOTE,
              }
            : WAITING
        },
        (a, b) => a.ready === b.ready && a.choice === b.choice && a.locked === b.locked
      ),
      set: choice => {
        const v = useP2p.getState().servers[place.room]
        if (v && v.history !== choice) void p2pServer.setHistory(place.room, choice)
      },
    }
  },
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
