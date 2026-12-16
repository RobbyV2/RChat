// The peer pipeline's side of the effects feed. A push, an own send or an own reaction is noted
// when it happens and reported once its row shows in the open conversation or thread, so a
// history page or a sync can never pass for a live delivery.
import type { Time } from '../../clock'
import { fxFeed } from '../../fx/feed'
import { P2pDm, P2pRoom } from '../../place/place'
import { sameEmoji } from '../../reactions'
import type { ReactContent } from '../content'
import type { EventRecord } from '../db'
import type { P2pMessage } from '../dm'
import type { Delivery } from '../sync'
import type { P2pApp } from './runtime'
import { chatKey, threadKey, type P2pState } from './store'

const WAIT_MS = 10_000
const MAX_WAITING = 32

type Waiting =
  | { kind: 'message'; id: string; via: 'push' | 'ack'; until: number }
  | {
      kind: 'reaction'
      id: string
      via: 'push' | 'toggle'
      actor: string
      emoji: string
      sentAt: number
      previous: number | null
      until: number
    }

interface Shown {
  key: string
  room: string
  dm: boolean
  // The open thread's list, a place of its own.
  thread: boolean
  rows: readonly P2pMessage[]
  // Every message of the list is loaded.
  whole: boolean
}

const lists = (s: P2pState): Shown[] => [
  ...(s.chat
    ? [
        {
          key: chatKey(s.chat),
          room: s.chat.room,
          dm: !s.chat.ch,
          thread: false,
          rows: s.chat.messages,
          whole: !s.chat.more && !s.chat.newer && !s.chat.loading,
        },
      ]
    : []),
  ...(s.thread
    ? [
        {
          key: threadKey(s.thread),
          room: s.thread.room,
          dm: !s.thread.ch,
          thread: true,
          rows: s.thread.messages,
          whole: false,
        },
      ]
    : []),
]

export function createPeerFx(clock: Time) {
  let waiting: Waiting[] = []
  const note = (entry: Waiting) => {
    waiting = [...waiting.filter(w => w.until > clock.elapsed()), entry].slice(-MAX_WAITING)
  }
  const until = () => clock.elapsed() + WAIT_MS
  return {
    // A message that came in a push frame, or this identity's own send.
    message(id: string, via: 'push' | 'ack') {
      note({ kind: 'message', id, via, until: until() })
    },
    // A reaction added in a push frame or by this identity; `previous` its chip's count before.
    reaction(
      id: string,
      via: 'push' | 'toggle',
      actor: string,
      emoji: string,
      sentAt: number,
      previous: number | null
    ) {
      note({ kind: 'reaction', id, via, actor, emoji, sentAt, previous, until: until() })
    },
    // A stored event from someone else, as the frame that brought it says.
    arrived(rec: EventRecord, via: Delivery) {
      if (via !== 'push') return
      if (rec.type === 'msg') return this.message(rec.id, 'push')
      if (rec.type !== 'react') return
      const content = rec.wire.c as Partial<ReactContent> | undefined
      if (content?.on !== true || typeof content.key !== 'string' || !rec.target) return
      this.reaction(rec.target, 'push', rec.sender, content.key, rec.wire.ev.ts, null)
    },
    // Reports what now shows. Called on each change of the identity's state.
    settle(app: P2pApp, state: P2pState) {
      if (!waiting.length) return
      const now = clock.elapsed()
      const shown = lists(state)
      waiting = waiting.filter(entry => {
        if (entry.until <= now) return false
        for (const list of shown) {
          const message = list.rows.find(row => row.id === entry.id)
          if (!message) continue
          const kind = list.thread ? 'thread' : 'main'
          const place = list.dm
            ? P2pDm.open(app, list.room, kind)
            : P2pRoom.open(app, list.room, kind)
          if (entry.kind === 'message') {
            if (message.pending) return !message.failed
            const { via } = entry
            const first = via === 'ack' && list.whole && list.rows.length === 1
            fxFeed.message(() =>
              via === 'ack'
                ? {
                    source: 'peer',
                    place,
                    key: list.key,
                    message,
                    via,
                    ...(first ? { first } : {}),
                  }
                : { source: 'peer', place, key: list.key, message, via }
            )
            return false
          }
          const chip = message.reactions.find(r => sameEmoji(r.key, entry.emoji))
          if (!chip) return true
          fxFeed.reaction(() => ({
            source: 'peer',
            place,
            key: list.key,
            via: entry.via,
            sentAt: entry.sentAt,
            id: entry.id,
            actor: entry.actor,
            automation: false,
            emoji: entry.emoji,
            added: true,
            previous: entry.previous ?? Math.max(0, chip.count - 1),
            count: chip.count,
          }))
          return false
        }
        return true
      })
    },
  }
}

export type PeerFx = ReturnType<typeof createPeerFx>
