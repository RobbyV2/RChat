import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { unload } from '../perms'
import { ChannelPermBit, type Channel, type ServerDetail, type SiteSettings } from '../types'
import { guestCanPost, visitorCaps, type PlaceOptIn, type VisitorSite } from '../visitors'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'

interface Case {
  site: VisitorSite
  place: PlaceOptIn
  signed_in: boolean
  caps: number
}

const CASES = JSON.parse(
  readFileSync(
    join(
      fileURLToPath(new URL('.', import.meta.url)),
      '..',
      '..',
      '..',
      '..',
      '..',
      'assets',
      'visitor_cases.json'
    ),
    'utf8'
  )
) as Case[]

const settings = { guests_enabled: true, guest_chat_enabled: true } as SiteSettings
const detail = (channel: Partial<Channel>, read_only: number[] = []) =>
  ({
    guest_chat: true,
    guest_voice: false,
    read_only,
    channels: [{ id: 1, name: 'general', kind: 'text', slowmode_seconds: 0, ...channel }],
  }) as unknown as ServerDetail
const view = ChannelPermBit.ViewChannels
const send = ChannelPermBit.SendMessages

describe('visitors hold the same here and on the server', () => {
  for (const [name, build] of [
    ['wasm', wasmBuild],
    ['js', jsBuild],
  ] as const)
    test(`every case (${name})`, async () => {
      await loadPerms(build)
      expect(CASES.length).toBe(66)
      for (const c of CASES)
        expect([c, visitorCaps(c.site, c.place, c.signed_in)]).toEqual([c, BigInt(c.caps)])
    })

  test('a guest posts where the channel says they hold Send, or by its restrictions when it says nothing', async () => {
    await loadPerms()
    expect(guestCanPost(settings, detail({ my_perms: view + send }), 1)).toBe(true)
    expect(guestCanPost(settings, detail({ my_perms: view }), 1)).toBe(false)
    expect(guestCanPost(settings, detail({ my_perms: view, restrict_send: false }), 1)).toBe(false)
    expect(guestCanPost(settings, detail({ my_perms: view + send, kind: 'voice' }), 1)).toBe(false)
    expect(guestCanPost(settings, detail({}), 1)).toBe(true)
    expect(guestCanPost(settings, detail({ restrict_send: true }), 1)).toBe(false)
    expect(guestCanPost(settings, detail({}, [1]), 1)).toBe(false)
    expect(
      guestCanPost({ ...settings, guest_chat_enabled: false }, detail({ my_perms: view + send }), 1)
    ).toBe(false)
    expect(guestCanPost({ ...settings, guests_enabled: false }, detail({}), 1)).toBe(false)
    expect(guestCanPost(settings, { ...detail({}), guest_chat: false } as ServerDetail, 1)).toBe(
      false
    )
  })

  test('nobody posts before the rules are loaded', async () => {
    unload()
    expect(guestCanPost(settings, detail({ my_perms: view + send }), 1)).toBe(false)
    await loadPerms()
  })
})
