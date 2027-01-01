import { realClock, type Clock } from '../session'
import { BridgeLink, type BridgeConfig, type LinkSocket } from './link'
import { startNode, type BridgeNode } from './node'
import { BridgeRooms } from './rooms'
import { BridgeVisits } from './visits'
import { BridgeVoice } from './voice'
import type { FrameLink } from '../room_frames'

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
  visits: BridgeVisits
  voice: BridgeVoice
  parts: BridgeNode
  config: () => BridgeConfig
  stop: () => void
}

export const startBridge = async (deps: BridgeDeps): Promise<Bridge> => {
  const clock = deps.clock ?? realClock
  let config: BridgeConfig = { on: false, serversMax: 0 }
  const made: {
    rooms?: BridgeRooms
    parts?: BridgeNode
    visits?: BridgeVisits
    voice?: BridgeVoice
  } = {}
  // The ids and read keys the instance keeps for the frames of each room, as it last said.
  const links = new Map<string, FrameLink[]>()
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
    onAsk: async ask => {
      const visits = made.visits
      if (!visits) return null
      if (ask.what === 'view') return visits.view(ask.room)
      if (ask.what === 'page' && ask.ch) return visits.page(ask.room, ask.ch, ask.before)
      if (ask.what === 'frame' && ask.frame) return visits.frameWithJoining(ask.room, ask.frame)
      if (ask.what === 'frame_page' && ask.frame) return visits.framePage(ask.room, ask.frame)
      if (ask.what === 'frame_forum' && ask.frame && ask.ch)
        return visits.frameForum(ask.room, ask.frame, ask.ch, ask.post, ask.before)
      if (ask.what === 'post' && ask.ch && ask.body !== undefined && ask.g)
        return visits.post(ask.room, ask.ch, ask.body, ask.reply, ask.g)
      if (ask.what === 'voice' && ask.ch && ask.g && made.voice)
        return made.voice.join(ask.room, ask.ch, ask.g, ask.hushed === true) ? {} : null
      return null
    },
    onVoice: {
      leave: (room, g) => made.voice?.leave(room, g),
      hush: (room, g, on) => made.voice?.hush(room, g, on),
      rtc: (room, g, to, payload) => made.voice?.rtc(room, g, to, payload),
    },
    onFramed: (room, frames) => void links.set(room, frames),
    onUp: () => {
      const { parts, rooms } = made
      if (!parts || !rooms) return
      link.hello(parts.node.ik, parts.node.peerId)
      rooms.tell(true)
    },
  })
  const parts = await startNode({
    transport: link.transport(),
    clock,
    db: deps.db,
    frameLinks: room => links.get(room) ?? null,
  })
  const rooms = new BridgeRooms({
    servers: parts.servers,
    clock,
    kept: {
      load: () => parts.store.meta<unknown>(ROOMS_META),
      save: value => parts.store.setMeta(ROOMS_META, value),
    },
    max: () => config.serversMax,
    report: facts => link.rooms(facts),
    reportFrames: (room, frames) =>
      link.frames(
        room,
        frames.map(f => ({ ...f }))
      ),
    reportPaused: (room, guests) => link.paused(room, guests),
    joinMs: deps.joinMs,
    graceMs: deps.graceMs,
    tickMs: deps.tickMs,
  })
  const visits = new BridgeVisits({
    servers: parts.servers,
    published: room => rooms.has(room),
    clock,
    push: ev => link.pushed({ ...ev }),
    sender: { send: (room, msg) => parts.servers.messages.send(room, msg) },
  })
  const voice = new BridgeVoice({
    servers: parts.servers,
    published: room => rooms.has(room),
    clock,
    tell: {
      state: (room, ch, users) => link.voiceState(room, ch, users),
      rtc: (room, g, from, payload) => link.voiceRtc(room, g, from, payload),
      out: (room, g) => link.voiceOut(room, g),
      voiced: (room, guests) => link.voiced(room, guests),
    },
  })
  made.parts = parts
  made.rooms = rooms
  made.visits = visits
  made.voice = voice
  const stop = () => {
    voice.stop()
    visits.stop()
    link.stop()
    rooms.stop()
    parts.stop()
  }
  try {
    await rooms.start()
    visits.start()
    voice.start()
    link.start()
    return { link, rooms, visits, voice, parts, config: () => config, stop }
  } catch (error) {
    stop()
    throw error
  }
}
