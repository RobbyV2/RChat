import { afterEach, describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join as joinPath } from 'node:path'
import { fileURLToPath } from 'node:url'
import type { JoinMode } from '../join_modes'
import { fromB64u } from '../p2p/canonical'
import { verifyTagged } from '../p2p/keys'
import {
  LISTING_TAG,
  listingBody,
  listingProblem,
  signListing,
  type ListingFields,
} from '../p2p/listing'
import { due, parsePuts } from '../p2p/listing_refresh'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'
import { Hub, ManualClock, joinWithCode, makeMember, stopAll } from './p2p_server_net'

type Fields = ListingFields & { room: string }
interface Cases {
  signed: Fields & { seed: string; ik: string; ts: number; sig: string }
  checks: (Fields & { ok: boolean; note: string })[]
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
      'listing_cases.json'
    ),
    'utf8'
  )
) as Cases

const fieldsOf = ({ name, about, by, mode, peers }: Fields): ListingFields => ({
  name,
  about,
  by,
  mode,
  peers,
})

describe('a listing reads the same here and on the server', () => {
  for (const [name, build] of [
    ['wasm', wasmBuild],
    ['js', jsBuild],
  ] as const)
    test(`every case (${name})`, async () => {
      await loadPerms(build)
      for (const c of CASES.checks)
        expect([c.note, listingProblem(c.room, fieldsOf(c)) === null]).toEqual([c.note, c.ok])
    })

  test('the signature is the one the server checks', () => {
    const v = CASES.signed
    const signed = signListing(fromB64u(v.seed), v.ik, v.room, fieldsOf(v), v.ts)
    expect(signed.sig).toBe(v.sig)
    expect(
      verifyTagged(v.ik, LISTING_TAG, listingBody(v.room, v.ik, fieldsOf(v), v.ts), v.sig)
    ).toBe(true)
  })
})

describe('what a device lists', () => {
  afterEach(() => stopAll())

  test('a listed room open to everyone, signed by a member who may change how people join', async () => {
    await loadPerms(wasmBuild)
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Book club')
    await joinWithCode(clock, a, room, b)
    const ts = 1_800_000_000
    expect(a.servers.codes.signedListing(room, ts)).toBeNull()
    await a.servers.emitter.setJoinMode(room, 'name')
    expect(a.servers.codes.signedListing(room, ts)).toBeNull()
    await a.servers.emitter.setJoinMode(room, 'name', undefined, true)
    const l = a.servers.codes.signedListing(room, ts)
    expect(l).not.toBeNull()
    const { ik, sig, ...rest } = l!
    expect(rest).toEqual({
      name: 'Book club',
      about: '',
      by: 'Alice',
      mode: 'name' as JoinMode,
      peers: [a.node.peerId, ...rest.peers.slice(1)],
      ts,
    })
    expect(ik).toBe(a.node.ik)
    expect(
      verifyTagged(ik, LISTING_TAG, listingBody(room, ik, fieldsOf({ ...l!, room }), ts), sig)
    ).toBe(true)
    expect(b.servers.codes.signedListing(room, ts)).toBeNull()
    await a.servers.emitter.setJoinMode(room, 'invite')
    expect(a.servers.codes.signedListing(room, ts)).toBeNull()
  }, 120_000)

  test('a device that does not let people in lists nothing', async () => {
    await loadPerms(wasmBuild)
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock, { servers: { letIn: () => 'off' } })
    const room = await a.servers.create('Quiet')
    await a.servers.emitter.setJoinMode(room, 'password', 'open sesame', true)
    expect(a.servers.views.view(room)?.join.listed).toBe(true)
    expect(a.servers.codes.signedListing(room, 1_800_000_000)).toBeNull()
  }, 120_000)
})

describe('the listings a device put', () => {
  test('are read defensively', () => {
    expect(parsePuts(null)).toEqual({})
    expect(parsePuts('{')).toEqual({})
    expect(parsePuts('{"v":2,"rooms":{}}')).toEqual({})
    expect(parsePuts('{"v":1,"rooms":{"r":{"at":5,"h":"x"}}}')).toEqual({ r: { at: 5, h: 'x' } })
  })

  test('are put again when what they list changes or a day passed', () => {
    const day = 86_400_000
    expect(due(undefined, 'h', 0)).toBe(true)
    expect(due({ at: 0, h: 'h' }, 'h', day - 1)).toBe(false)
    expect(due({ at: 0, h: 'h' }, 'g', 1)).toBe(true)
    expect(due({ at: 0, h: 'h' }, 'h', day)).toBe(true)
  })
})
