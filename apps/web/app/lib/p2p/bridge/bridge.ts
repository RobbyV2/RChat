import { realClock, type Clock } from '../session'
import { BridgeLink, type BridgeConfig, type LinkSocket } from './link'
import { startNode, type BridgeNode } from './node'
import { BridgeRooms } from './rooms'

// The bridge as one piece: its link to the server, its node, and the rooms it is published in.

const ROOMS_META = 'bridge_rooms'

export interface BridgeDeps {
  open: () => LinkSocket
  clock?: Clock
  db?: string
  dialMs?: number
  retryMs?: number
  joinMs?: number
  graceMs?: number
  tickMs?: number
}

export interface Bridge {
  link: BridgeLink
  rooms: BridgeRooms
  parts: BridgeNode
  config: () => BridgeConfig
  stop: () => void
}

export const startBridge = async (deps: BridgeDeps): Promise<Bridge> => {
  const clock = deps.clock ?? realClock
  let config: BridgeConfig = { on: false, serversMax: 0 }
  const made: { rooms?: BridgeRooms; parts?: BridgeNode } = {}
  const link: BridgeLink = new BridgeLink({
    open: deps.open,
    clock,
    dialMs: deps.dialMs ?? 15_000,
    retryMs: deps.retryMs ?? 5_000,
    onConfig: next => {
      config = next
      link.serve(next.on)
    },
    onJoin: async code =>
      config.on && made.rooms ? made.rooms.join(code) : { ok: false, why: 'refused' },
    onReplied: reply => {
      if (reply.ok) made.rooms?.replied(reply.room)
    },
    onLeave: room => void made.rooms?.leave(room),
    onUp: () => {
      const { parts, rooms } = made
      if (!parts || !rooms) return
      link.hello(parts.node.ik, parts.node.peerId)
      rooms.tell(true)
    },
  })
  const parts = await startNode({ transport: link.transport(), clock, db: deps.db })
  const rooms = new BridgeRooms({
    servers: parts.servers,
    clock,
    kept: {
      load: () => parts.store.meta<unknown>(ROOMS_META),
      save: value => parts.store.setMeta(ROOMS_META, value),
    },
    max: () => config.serversMax,
    report: facts => link.rooms(facts),
    joinMs: deps.joinMs,
    graceMs: deps.graceMs,
    tickMs: deps.tickMs,
  })
  made.parts = parts
  made.rooms = rooms
  await rooms.start()
  link.start()
  return {
    link,
    rooms,
    parts,
    config: () => config,
    stop: () => {
      link.stop()
      rooms.stop()
      parts.stop()
    },
  }
}
