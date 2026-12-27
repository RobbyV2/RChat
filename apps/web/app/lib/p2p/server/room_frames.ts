import { b64u, randomBytes } from '../canonical'
import type { Message } from '../frames'
import {
  FRAMES_FULL_TEXT,
  FRAME_LINK_ORIGINS_TEXT,
  FRAME_ORIGINS_MAX,
  FRAME_ORIGINS_TEXT,
  FRAMES_PER_ROOM,
  frameLinksOf,
  frameOf,
  frameOrigin,
  roomFrames,
  type FrameChange,
  type FrameLink,
} from '../room_frames'
import { liveCerts, peerId } from '../keys'
import type { Session } from '../session'
import { can, membershipOf, P } from '../state'
import { malformed, readRoom, unentitled, volume } from '../strike'
import { parseVisitors } from '../visitors'
import type { ServerCtx } from './context'
import { ServerError } from './types'

// A room's frames: who holds Manage server writes the `frame` register, and asks a bridge the
// room is published through (`wbkey`) for the public id and read key its instance keeps for each
// frame. A bridge answers only members who hold Manage server.

const CANT_TEXT = 'Needs the Manage server permission'
const UNKNOWN_TEXT = 'That frame is gone'
const CHANNEL_TEXT = 'Choose a channel of the right kind'
const ASKS_PER_SESSION = 60

function manager(cx: ServerCtx, room: string) {
  const s = cx.sumOf(room)
  if (cx.myMembership(room) !== 'join' || !can(s, cx.me, P.ManageServer))
    throw new ServerError(CANT_TEXT)
  return s
}

// Makes a frame (`id` null) or changes or removes one. Returns the frame's id.
export async function saveFrame(
  cx: ServerCtx,
  room: string,
  id: string | null,
  change: FrameChange
): Promise<string> {
  const frame = id ?? b64u(randomBytes(16))
  await cx.locked(room, async () => {
    const s = manager(cx, room)
    const raw = s.frames[frame]
    const now = frameOf(raw)
    if (id !== null && !now) throw new ServerError(UNKNOWN_TEXT)
    if ('remove' in change) {
      await cx.emitNow(room, 'frame', () => ({ ...raw, id: frame, gone: true }))
      return
    }
    if (id === null && roomFrames(s.frames).length >= FRAMES_PER_ROOM)
      throw new ServerError(FRAMES_FULL_TEXT)
    const kind = s.channels[change.ch]?.kind ?? 'text'
    if (!s.channels[change.ch] || (kind === 'voice') !== (change.mode === 'voice'))
      throw new ServerError(CHANNEL_TEXT)
    const origins = change.origins.map(frameOrigin)
    if (origins.length > FRAME_ORIGINS_MAX || origins.some(o => o === null))
      throw new ServerError(FRAME_ORIGINS_TEXT)
    if (change.mode === 'read_link' && origins.length === 0)
      throw new ServerError(FRAME_LINK_ORIGINS_TEXT)
    await cx.emitNow(room, 'frame', () => ({
      ...raw,
      id: frame,
      ch: change.ch,
      mode: change.mode,
      on: change.on,
      composer: kind !== 'forum' && change.composer,
      origins: [...new Set(origins as string[])].sort(),
      rev: (now?.rev ?? 0) + (change.renew ? 1 : 0),
    }))
    if (!cx.sumOf(room).frames[frame]) throw new ServerError("Couldn't save the frame")
  })
  return frame
}

// The links of the room's frames, from the first bridge of the room that answers; null when
// none does.
export async function frameLinks(cx: ServerCtx, room: string): Promise<FrameLink[] | null> {
  const s = manager(cx, room)
  for (const ik of parseVisitors(s.visitors).bridges) {
    if (membershipOf(s, ik) !== 'join') continue
    const d = cx.deps.node.anyDevicesOf(ik)
    for (const cert of d ? liveCerts(d.certs, d.revocations) : []) {
      const session = await cx.deps.node.dialPeer(peerId(cert.dk), { rci: room }).catch(() => null)
      if (session?.remote?.ik !== ik) continue
      const reply = await cx.request(session, { t: 'wbkey', room })
      if (reply?.t === 'wbkeyed' && reply.ok === true) return frameLinksOf(reply.frames)
    }
  }
  return null
}

const asks = new WeakMap<Session, number>()

// A member asks for the links of a room's frames. Only a bridge has them, and only a member who
// holds Manage server gets them.
export function onFrameKeys(cx: ServerCtx, m: Message, s: Session) {
  const r = s.remote
  const read = readRoom(m)
  if ('unknown' in read) return
  if (!r || 'strike' in read) return s.strike(malformed('room'))
  const { room } = read.v
  const n = (asks.get(s) ?? 0) + 1
  asks.set(s, n)
  if (n > ASKS_PER_SESSION) return s.strike(volume('wbkey'))
  const links = cx.deps.frameLinks
  if (!links) return
  const answer = (frames: FrameLink[] | null) =>
    void s
      .send({ t: 'wbkeyed', room, ok: frames !== null, ...(frames ? { frames } : {}) })
      .catch(() => {})
  if (cx.myMembership(room) !== 'join') return answer(null)
  const st = cx.sumOf(room)
  if (membershipOf(st, r.ik) !== 'join' || !can(st, r.ik, P.ManageServer)) {
    answer(null)
    return s.strike(unentitled('wbkey'))
  }
  const live = new Set(roomFrames(st.frames).map(f => f.id))
  const held = links(room)
  answer(held ? held.filter(l => live.has(l.frame)) : null)
}
