'use client'
import { openActionMenu } from '../../lib/actions/menu'
import { useAccount } from '../../lib/client/react'
import { labelWith, roomName } from '../../lib/names'
import { useStore } from '../../lib/store'
import type { RoomFollow } from '../../lib/visit/room_visits'
import { longPress } from '../context_menu'
import { Tile } from '../controls'
import { Surface } from '../layout'
import { useNameLabel } from '../name'
import { ServerIcon } from '../server_about'

function RoomTile({ room, active }: { room: RoomFollow; active: boolean }) {
  const acct = useAccount()
  const open = useStore(s => s.openRoomVisit)
  const called = useNameLabel(roomName(room.name))
  return (
    <Tile
      data-room-follow={room.id}
      aria-current={active ? 'page' : undefined}
      onClick={() => open(room.id)}
      {...longPress((x, y) =>
        openActionMenu(
          x,
          y,
          { kind: 'visited_room', id: room.id, name: room.name },
          undefined,
          acct
        )
      )}
      tone={active ? 'p2p-server-active' : 'p2p-server'}
      label={labelWith`${called}, published peer-to-peer server`}
    >
      <ServerIcon seed={room.id} name={room.name} kind="letter" />
    </Tile>
  )
}

// The published P2P servers this profile follows from outside, in a dashed group of the rail.
export function RoomVisitTiles() {
  const acct = useAccount()
  const follows = acct.rooms.useRooms(s => s.follows)
  const open = acct.rooms.useRooms(s => s.open?.id ?? null)
  if (!follows.length) return null
  return (
    <div
      data-rail="rooms"
      className="shrink-0 rounded-group border-2 border-dashed border-tertiary/70"
    >
      <Surface pad="2xs" gap="sm" align="center" tone="plain" radius="group">
        {follows.map(room => (
          <RoomTile key={room.id} room={room} active={open === room.id} />
        ))}
      </Surface>
    </div>
  )
}
