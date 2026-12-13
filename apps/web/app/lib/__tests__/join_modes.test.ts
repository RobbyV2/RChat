import { afterEach, beforeAll, describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join as joinPath } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  ROOM_JOIN,
  joinAdmits,
  joinListable,
  joinSwitch,
  keyMatches,
  makeRoomPassword,
  parseRoomJoin,
  roomJoinContent,
  roomPasswordKey,
  type JoinMode,
  type JoinProof,
} from '../join_modes'
import { REDEEM_TEXT } from '../p2p/server'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'
import {
  Hub,
  ManualClock,
  joinWithCode,
  makeMember,
  pump,
  stopAll,
  withLimits,
} from './p2p_server_net'

// What a refused promise says; null when it went through.
const refusal = (p: Promise<unknown>) =>
  p.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

interface Cases {
  admits: { mode: JoinMode; proof: JoinProof; ok: boolean }[]
  modes: { mode: JoinMode; listable: boolean }[]
  switch: { from: JoinMode; to: JoinMode; revoke_codes: boolean; standing_link: boolean }[]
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
      'join_mode_cases.json'
    ),
    'utf8'
  )
) as Cases

describe('join modes read the same here and on the server', () => {
  for (const [name, build] of [
    ['wasm', wasmBuild],
    ['js', jsBuild],
  ] as const)
    test(`every mode, proof and switch (${name})`, async () => {
      await loadPerms(build)
      for (const c of CASES.admits)
        expect([c.mode, c.proof, joinAdmits(c.mode, c.proof)]).toEqual([c.mode, c.proof, c.ok])
      for (const c of CASES.modes)
        expect([c.mode, joinListable(c.mode)]).toEqual([c.mode, c.listable])
      for (const c of CASES.switch)
        expect([c.from, c.to, joinSwitch(c.from, c.to)]).toEqual([
          c.from,
          c.to,
          { revokeCodes: c.revoke_codes, standingLink: c.standing_link },
        ])
    })
})

describe('a room keeps how people join in a register', () => {
  test('each field is read on its own, a malformed one as the default', () => {
    expect(parseRoomJoin(null)).toEqual(ROOM_JOIN)
    expect(parseRoomJoin({ mode: 'name', listed: true })).toEqual({
      mode: 'name',
      listed: true,
      pw: null,
    })
    expect(parseRoomJoin({ mode: 'open', listed: 'yes', pw: { salt: 1 } })).toEqual(ROOM_JOIN)
    const pw = { salt: 'AAAAAAAAAAAAAAAAAAAAAA', m: 19456, t: 2, p: 1, h: 'A'.repeat(43) }
    expect(parseRoomJoin({ mode: 'password', pw }).pw).toEqual(pw)
    expect(parseRoomJoin({ mode: 'password', pw: { ...pw, m: 1 << 20 } }).pw).toBeNull()
  })

  test('a write keeps the fields it does not change, a newer app’s included', () => {
    expect(roomJoinContent({ mode: 'invite', glow: 1 }, { mode: 'name' })).toEqual({
      mode: 'name',
      glow: 1,
    })
    expect(roomJoinContent({ mode: 'password', pw: { salt: 'x' } }, { pw: null })).toEqual({
      mode: 'password',
    })
  })

  test('a password makes a key only it makes', async () => {
    const pw = await makeRoomPassword('swordfish!')
    expect(keyMatches(await roomPasswordKey('swordfish!', pw), pw)).toBe(true)
    expect(keyMatches(await roomPasswordKey('swordfish?', pw), pw)).toBe(false)
  })
})

describe('joining a room with its link', () => {
  beforeAll(() => loadPerms())
  afterEach(() => stopAll())

  test('anyone with the link of a room open to everyone, a password room with its password, nobody in a closed one', async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const d = await makeMember(hub, 'Dave', clock)
    const room = await a.servers.create('Lobby')
    const link = a.servers.codes.linkText(room)
    expect(await refusal(b.servers.codes.joinByLink(link))).not.toBeNull()
    await a.servers.emitter.setJoinMode(room, 'name')
    expect(a.servers.views.view(room)?.join.mode).toBe('name')
    await b.servers.codes.joinByLink(link)
    await pump(clock, () => b.servers.myMembership(room) === 'join', 'Bob joined by link')
    await a.servers.emitter.setJoinMode(room, 'password', 'open sesame')
    expect(await refusal(c.servers.codes.joinByLink(link))).toBe(REDEEM_TEXT.password)
    expect(await refusal(c.servers.codes.joinByLink(link, 'not it at all'))).toBe(REDEEM_TEXT.wrong)
    await c.servers.codes.joinByLink(link, 'open sesame')
    await pump(clock, () => c.servers.myMembership(room) === 'join', 'Carol joined with it')
    const code = await a.servers.issueCode(room, 60 * 60_000)
    await a.servers.emitter.setJoinMode(room, 'closed')
    expect(Object.keys(a.servers.sumOf(room).codes)).toEqual([])
    expect(await refusal(d.servers.codes.joinByLink(link, 'open sesame'))).toBe(REDEEM_TEXT.closed)
    expect(await refusal(d.servers.codes.redeem(code))).not.toBeNull()
    expect(await refusal(a.servers.issueCode(room, 60 * 60_000))).toBe(
      'This server is closed to new members.'
    )
    await a.servers.emitter.setJoinMode(room, 'invite')
    await joinWithCode(clock, a, room, d)
  }, 120_000)

  test(
    'wrong passwords from one identity lock it out of the room for a while',
    () =>
      withLimits(
        l => {
          l.server.redeems = 20
        },
        async () => {
          const hub = new Hub()
          const clock = new ManualClock()
          const a = await makeMember(hub, 'Alice', clock)
          const c = await makeMember(hub, 'Carol', clock)
          const room = await a.servers.create('Vault')
          await a.servers.emitter.setJoinMode(room, 'password', 'open sesame')
          const link = a.servers.codes.linkText(room)
          for (let i = 0; i < 5; i++)
            expect(await refusal(c.servers.codes.joinByLink(link, `guess ${i}!`))).toBe(
              REDEEM_TEXT.wrong
            )
          expect(await refusal(c.servers.codes.joinByLink(link, 'open sesame'))).toBe(
            REDEEM_TEXT.busy
          )
          await clock.advance(16 * 60_000)
          expect(await refusal(c.servers.codes.joinByLink(link, 'open sesame'))).toBeNull()
        }
      ),
    120_000
  )

  test('a member who may not change it, and a device that does not let people in', async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock, { servers: { letIn: () => 'off' } })
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const room = await a.servers.create('Quiet')
    await joinWithCode(clock, a, room, b)
    expect(await refusal(b.servers.emitter.setJoinMode(room, 'name'))).not.toBeNull()
    await a.servers.emitter.setJoinMode(room, 'name')
    expect(await refusal(c.servers.codes.joinByLink(a.servers.codes.linkText(room)))).not.toBeNull()
  }, 120_000)
})
