import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join as joinPath } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  customCode,
  inviteChoices,
  inviteLanding,
  invitesPaused,
  inviteStopped,
  parseRoomPause,
  pauseUntil,
  roomPauseContent,
  reusableLink,
  type InviteSide,
  type MakerState,
  type OwnLink,
} from '../invite_rules'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'

interface Cases {
  lifetimes: { side: InviteSide; choices: { label: string; secs: number | null }[] }[]
  default_lifetime: number
  uses: (number | null)[]
  stopped: { maker: MakerState['kind']; may_invite?: boolean; stop: string | null }[]
  reusable: {
    note: string
    rows: OwnLink[]
    channel: string | null
    now: number
    id: number | null
  }[]
  pause_until: { hours: number | null; now: number; until?: number | null; refused?: true }[]
  paused: { at: number | null; until: number | null; now: number; paused: boolean }[]
  custom_code: { raw: string; code?: string; why?: string }[]
  landing: { channel: string | null; viewable: boolean; lands: string | null }[]
}

const CASES = JSON.parse(
  readFileSync(
    joinPath(
      fileURLToPath(new URL('.', import.meta.url)),
      '..',
      '..',
      '..',
      '..',
      '..',
      'assets',
      'invite_cases.json'
    ),
    'utf8'
  )
) as Cases

const maker = (c: Cases['stopped'][number]): MakerState =>
  c.maker === 'member' ? { kind: 'member', mayInvite: c.may_invite === true } : { kind: c.maker }

describe('invite rules read the same here and on the server', () => {
  test('the pause register keeps unknown fields when paused or resumed', () => {
    const wire = { p: true, until: 123, extra: 'newer client' }
    expect(parseRoomPause(wire)).toEqual({ until: 123 })
    expect(parseRoomPause({ p: true })).toEqual({ until: null })
    expect(parseRoomPause({ p: true, until: 'bad' })).toBeNull()
    expect(parseRoomPause({ p: false })).toBeNull()
    expect(roomPauseContent(wire, { until: null })).toEqual({ p: true, extra: 'newer client' })
    expect(roomPauseContent(wire, null)).toEqual({ p: false, extra: 'newer client' })
  })

  for (const [name, build] of [
    ['wasm', wasmBuild],
    ['js', jsBuild],
  ] as const)
    test(`every case (${name})`, async () => {
      await loadPerms(build)
      for (const l of CASES.lifetimes) {
        const c = inviteChoices(l.side)
        expect([l.side, c.lifetimes]).toEqual([l.side, l.choices])
        expect([c.defaultLifetime, c.uses]).toEqual([CASES.default_lifetime, CASES.uses])
      }
      for (const s of CASES.stopped)
        expect([s, inviteStopped(maker(s)) as string | null]).toEqual([s, s.stop])
      for (const r of CASES.reusable)
        expect([r.note, reusableLink(r.rows, r.channel, r.now)]).toEqual([r.note, r.id])
      for (const p of CASES.pause_until)
        expect([p, pauseUntil(p.hours, p.now)]).toEqual([p, p.refused ? undefined : p.until])
      for (const p of CASES.paused)
        expect([p, invitesPaused(p.at, p.until, p.now)]).toEqual([p, p.paused])
      for (const k of CASES.custom_code) {
        const got = customCode(k.raw)
        expect([k.raw, 'code' in got ? got.code : got.why]).toEqual([k.raw, k.code ?? k.why ?? ''])
      }
      for (const l of CASES.landing)
        expect([l, inviteLanding(l.channel, l.viewable)]).toEqual([l, l.lands])
    })
})
