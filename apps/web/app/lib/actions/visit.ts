import { Link2, LogIn, X } from 'lucide-react'
import { copyText } from '../clipboard'
import { roomPath } from '../visit/room_visits'
import type { Action, ActionCtx } from './types'

// A published P2P server on the rail of someone who reads it from outside.

const roomOf = ({ target }: ActionCtx) => (target.kind === 'visited_room' ? target : null)

const base = {
  scope: 'app',
  targets: ['visited_room'],
  available: (ctx: ActionCtx) => !!roomOf(ctx),
} as const

export const visitedRoomActions: Action[] = [
  {
    ...base,
    id: 'visited_room_open',
    title: 'Open',
    icon: LogIn,
    run: ctx => {
      const room = roomOf(ctx)
      if (room) ctx.acct.store.getState().openRoomVisit(room.id)
    },
  },
  {
    ...base,
    id: 'visited_room_copy_link',
    title: 'Copy link',
    icon: Link2,
    run: async ctx => {
      const room = roomOf(ctx)
      if (room) await copyText(`${ctx.acct.conn.origin}${roomPath(room.id)}`, 'Copied', ctx.acct)
    },
  },
  {
    ...base,
    id: 'visited_room_remove',
    title: 'Remove from list',
    icon: X,
    run: ctx => {
      const room = roomOf(ctx)
      if (!room) return
      if (ctx.acct.rooms.useRooms.getState().open?.id === room.id)
        ctx.acct.store.getState().closeRoomVisit()
      ctx.acct.rooms.unfollow(room.id)
    },
  },
]
