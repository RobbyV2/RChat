import { bit, hasBit } from '../../perms'
import { canView, schedulesStage, rulesOf, RULES_NEXT } from '../acl/rules'
import { chanFactsOf, channelMaskOf, membershipOf, outranks, isOwner, timedOut } from '../state'
import type { StagePolicy } from '../stage_live'
import type { ServerCtx } from './context'
import { isVoiceChannel } from './search'
import { switchesIn } from './switches'

export function stagePolicy(cx: ServerCtx): StagePolicy {
  const choices = new WeakMap<object, Map<string, boolean>>()
  const allowed = (room: string, ch: string, ik: string) => {
    const s = cx.sumOf(room)
    return (
      membershipOf(s, ik) === 'join' &&
      canView(chanFactsOf(s), ik, ch) &&
      (rulesOf(s.rules) < RULES_NEXT || hasBit(channelMaskOf(s, ik, ch), bit('Connect')))
    )
  }
  const moderator = (room: string, ch: string, ik: string) => {
    const s = cx.sumOf(room)
    return (
      allowed(room, ch, ik) &&
      !timedOut(s, ik, cx.clock.now()) &&
      schedulesStage(chanFactsOf(s), ik, ch)
    )
  }
  const above = (room: string, ch: string, ik: string, to: string) => {
    const s = cx.sumOf(room)
    return (
      ik === to ||
      (!isOwner(s, to) && (!schedulesStage(chanFactsOf(s), to, ch) || outranks(s, ik, to)))
    )
  }
  return {
    enabled: (room, ch) => {
      if (cx.stopped || cx.readOnly(room) || !isVoiceChannel(cx, room, ch)) return false
      const s = cx.sumOf(room)
      let cache = choices.get(s)
      if (!cache) choices.set(s, (cache = new Map()))
      const key = cx.me + '\n' + ch
      if (!cache.has(key))
        cache.set(key, allowed(room, ch, cx.me) && !!switchesIn(cx, room, ch).part('calls'))
      return cache.get(key) === true
    },
    moderator,
    above,
    canAct: (room, ik) => !timedOut(cx.sumOf(room), ik, cx.clock.now()),
    revision: room => cx.sumOf(room),
    heads: async (room, dev) =>
      (await cx.host.plan(room, { a: cx.me, dev, L: 'c', t: 'revent' })).ap,
    async judge(room, ch, rows) {
      const inputs = rows.map(({ record: r, signed }) => ({
        id: r.id,
        t: r.kind,
        a: r.by,
        dev: signed.dk,
        seq: r.n,
        ap: [...r.ap],
        ts: r.at,
        c: { ch, ...(r.to ? { to: r.to } : {}) },
      }))
      try {
        return await cx.host.stageAuthority(room, inputs)
      } catch (e) {
        // A page can meet a still-cached older evaluator. Its current facts
        // certify only an identical ACL position. Never guess at old grants.
        if (!(e instanceof Error) || !e.message.includes('unknown request stageAuthority')) throw e
        const heads = cx.sumOf(room).heads
        return rows.map(({ record: r }) => {
          if (r.ap.length !== heads.length || !r.ap.every(id => heads.includes(id))) return null
          if (r.kind === 'down' && r.by === r.to) return true
          return (
            moderator(room, ch, r.by) &&
            (!r.to || r.kind === 'lower' || above(room, ch, r.by, r.to))
          )
        })
      }
    },
  }
}
