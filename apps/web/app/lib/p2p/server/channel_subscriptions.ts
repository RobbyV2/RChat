import * as views from './views'
import { sharedRules } from '../../perms'
// A room subscription has one signed register in each room. Their public id links them.
import { stateAt } from './follow_delivery'
import { isOff, offText } from '../../features/switches'
import { followManagerBits } from '../acl/rules'
import { b64u, randomBytes } from '../canonical'
import { AGREED } from '../limits'
import { clip } from '../rate'
import { can, channelsOf, membershipOf, nameOf, P } from '../state'
import { validFollow, followOf, followerOf } from '../follow_records'
import { switchesIn } from './switches'
import type { ServerCtx } from './context'
import { ServerError } from './types'

function open(cx: ServerCtx, room: string, ch: string) {
  const s = cx.sumOf(room)
  if (membershipOf(s, cx.me) !== 'join' || !views.canViewCh(cx, room, ch))
    throw new ServerError('Channel not found')
  if ((s.members[cx.me]?.timeoutUntil ?? -Infinity) > cx.clock.now())
    throw new ServerError("You're timed out in this server")
  const channel = channelsOf(s, cx.local.display).find(c => c.id === ch && c.kind === 'text')
  if (!channel) throw new ServerError('Choose a text channel')
  return { s, channel, name: clip(nameOf(s, cx.local.display)?.name ?? 'Server', 96) }
}

function enabled(
  cx: ServerCtx,
  room: string,
  ch: string,
  key: 'following' | 'follow_out' | 'follow_in'
) {
  const value = switchesIn(cx, room, ch).on(key)
  if (isOff(value)) throw new ServerError(offText(key, value.at))
}

function source(cx: ServerCtx, room: string, ch: string) {
  const place = open(cx, room, ch)
  enabled(cx, room, ch, 'following')
  if (place.s.annc[ch]?.on !== true)
    throw new ServerError("This channel isn't an announcement channel")
  enabled(cx, room, ch, 'follow_out')
  return place
}
function destination(cx: ServerCtx, room: string, ch: string, active: boolean) {
  const place = open(cx, room, ch)
  if (!can(place.s, cx.me, followManagerBits()))
    throw new ServerError("You can't manage follows in this server")
  if (active) {
    enabled(cx, room, ch, 'following')
    enabled(cx, room, ch, 'follow_in')
  }
  return place
}
function capacity(
  cx: ServerCtx,
  room: string,
  ch: string,
  src: string,
  sch: string,
  except?: string
) {
  const { s } = destination(cx, room, ch, true)
  const all = Object.values(s.fol).filter(v => v.id !== except)
  const here = all.filter(f => f.ch === ch)
  if (here.some(f => f.src === src && f.sch === sch))
    throw new ServerError('This channel already follows that channel')
  const max = s.intake[ch]?.max
  const cap = sharedRules().follow_cap(
    JSON.stringify({ channel: here.length, server: all.length, followers: 0 }),
    JSON.stringify({
      channel: AGREED.followsPerChannel,
      server: AGREED.followsPerRoom,
      followers: AGREED.followersPerChannel,
      channel_override: typeof max === 'number' ? max : null,
    })
  )
  if (cap === 'channel') throw new ServerError('This channel follows the most channels it can')
  if (cap === 'server') throw new ServerError('This server follows the most channels it can')
}

export async function followChannel(
  cx: ServerCtx,
  src: string,
  sch: string,
  room: string,
  ch: string
): Promise<string> {
  if (src === room) throw new ServerError('Pick a channel in another server')
  const id = b64u(randomBytes(16))
  const target = destination(cx, room, ch, true)
  capacity(cx, room, ch, src, sch)
  await cx.locked(src, async () => {
    const { s } = source(cx, src, sch)
    if (Object.values(s.fwr).filter(f => f.ch === sch).length >= AGREED.followersPerChannel)
      throw new ServerError('This channel has the most followers it can have')
    await cx.emitNow(src, 'fwr', () => ({ id, ch: sch, dn: target.name }))
    if (!cx.sumOf(src).fwr[id]) throw new ServerError("This channel couldn't accept the follow")
  })
  try {
    await cx.locked(room, async () => {
      const from = source(cx, src, sch)
      capacity(cx, room, ch, src, sch)
      await cx.emitNow(room, 'fol', () => ({
        id,
        ch,
        src,
        sch,
        rn: from.name,
        cn: clip(from.channel.name, 96),
        keeper: cx.me,
      }))
      if (!cx.sumOf(room).fol[id]) throw new ServerError("This channel couldn't accept the follow")
    })
    return id
  } catch (error) {
    // The destination could have changed after the source accepted its half.
    await cx.emit(src, 'fwr', () => ({ id, ch: sch, gone: true })).catch(() => {})
    throw error
  }
}

export async function changeFollow(
  cx: ServerCtx,
  room: string,
  id: string,
  change: { channel: string } | { takeOver: true } | { remove: true }
) {
  const former = await cx.locked(room, async () => {
    const f = cx.sumOf(room).fol[id]
    if (
      !f ||
      !validFollow(f) ||
      typeof f.ch !== 'string' ||
      typeof f.src !== 'string' ||
      typeof f.sch !== 'string'
    )
      throw new ServerError('Unknown follow')
    destination(cx, room, f.ch, false)
    if ('remove' in change) {
      await cx.emitNow(room, 'fol', () => ({ ...f, gone: true }))
    } else {
      const ch = 'channel' in change ? change.channel : f.ch
      if ('takeOver' in change) source(cx, f.src, f.sch)
      if (ch !== f.ch) capacity(cx, room, ch, f.src, f.sch, id)
      await cx.emitNow(room, 'fol', () => ({
        ...f,
        ch,
        keeper: 'takeOver' in change ? cx.me : f.keeper,
      }))
    }
    return { src: f.src, sch: f.sch, mine: f.keeper === cx.me }
  })
  if ('remove' in change && former.mine && views.canViewCh(cx, former.src, former.sch)) {
    await cx.emit(former.src, 'fwr', () => ({ id, ch: former.sch, gone: true })).catch(() => {})
  }
}

export async function removeFollower(cx: ServerCtx, room: string, ch: string, id: string) {
  await cx.locked(room, async () => {
    const { s } = open(cx, room, ch)
    if (!can(s, cx.me, P.ManageChannels)) throw new ServerError("You can't manage this channel")
    const f = s.fwr[id]
    if (!f || f.ch !== ch) throw new ServerError('Unknown follower')
    await cx.emitNow(room, 'fwr', () => ({ ...f, gone: true }))
  })
}

export function lists(cx: ServerCtx, room: string, ch: string) {
  const { s } = open(cx, room, ch)
  return {
    follows: can(s, cx.me, followManagerBits())
      ? Object.values(s.fol).flatMap(raw => {
          const f = followOf(raw)
          if (f?.ch !== ch) return []
          const key = room + '|' + f.id,
            observed = cx.followDelivery.states.get(key),
            write = s.followWrites['fol:' + f.id]
          const state = stateAt(
            cx,
            room,
            f,
            observed?.version === write?.event ? observed?.state : undefined
          )
          return [
            {
              ...f,
              state,
              at: typeof write?.at === 'number' ? write.at : 0,
              error: cx.followDelivery.errors.get(key),
            },
          ]
        })
      : [],
    followers: can(s, cx.me, P.ManageChannels)
      ? Object.values(s.fwr).flatMap(raw => {
          const f = followerOf(raw)
          return f?.ch === ch ? [{ ...f, at: s.followWrites['fwr:' + f.id]?.at ?? 0 }] : []
        })
      : [],
  }
}
