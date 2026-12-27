import { beforeAll, describe, expect, test } from 'bun:test'
import {
  On,
  Switches,
  isOff,
  offLine,
  offRefusal,
  offText,
  p2pSiteChoices,
  siteChoices,
} from '../features/switches'
import { unload } from '../perms'
import { loadPerms } from './helpers/perms'

beforeAll(() => loadPerms())

const at = (server: Record<string, boolean> | null, site: Record<string, boolean> = {}) =>
  Switches.of({ site, server, channel: null, textOnly: false })

describe('feature switches', () => {
  test('feature reads have a stable snapshot while the permission rules load', async () => {
    const levels = { attachments: true }
    unload()
    let pending: Switches
    try {
      pending = at(levels)
      expect(pending.part('attachments')).toBeNull()
      expect(pending.localGifs).toBe(false)
      expect(at(levels)).toBe(pending)
    } finally {
      await loadPerms()
    }
    expect(at(levels)).not.toBe(pending)
    expect(at(levels).part('attachments') instanceof On).toBe(true)
    expect(pending.part('attachments')).toBeNull()
  })

  test('only switches decide that a feature is on', () => {
    expect(at({}).on('attachments') instanceof On).toBe(true)
    expect(() => new On(Symbol('mine') as never, 'attachments')).toThrow()
    expect(at({ attachments: false }).part('attachments')).toBeNull()
  })

  test('a local GIF picker needs file access and follows explicit place restrictions', () => {
    const site = { gifs: false }
    for (const server of [null, {}]) {
      expect(at(server, site).part('gifs')).toBeNull()
      expect(at(server, site).localGifs).toBe(true)
    }
    expect(at({ attachments: false }, { gifs: true }).localGifs).toBe(false)
    expect(at({ gifs: false }, site).localGifs).toBe(false)
    const levels = { site, server: {}, channel: {}, textOnly: false }
    expect(Switches.of({ ...levels, channel: { gifs: false } }).localGifs).toBe(false)
    expect(Switches.of({ ...levels, textOnly: true }).localGifs).toBe(false)
  })

  test('an off feature says where, and refuses as the server does', () => {
    const off = at({ attachments: false }).on('attachments')
    if (!isOff(off)) throw new Error('on')
    expect(offText('attachments', 'server')).toBe('Files are turned off in this server')
    expect(offText('calls', 'site')).toBe('Calls are turned off on this site')
    expect(offRefusal(off)).toEqual({
      error: 'Files are turned off in this server',
      reason: {
        kind: 'off_server',
        control: 'attachments',
        value: null,
        field: null,
        retry_after: null,
        until: null,
        channel: null,
        problems: null,
        device: null,
        epoch: null,
        detail: null,
      },
      rule_message: null,
      second_factor: null,
      setup: null,
    })
    expect(offLine(off)).toBe('Turned off in this server.')
    const site = at({ calls: true }, { calls: false }).on('calls')
    if (!isOff(site)) throw new Error('on')
    expect([site.at, offLine(site)]).toEqual(['site', 'Turned off on this site.'])
    const parent = at(
      { guest_voice_enabled: true },
      { guests_enabled: false, guest_voice_enabled: true }
    ).on('guest_voice_enabled')
    if (!isOff(parent)) throw new Error('on')
    expect(offLine(parent)).toBe('Off while guests are turned off.')
  })

  test('the site level reads the instance settings; P2P places follow it only where it governs P2P', () => {
    expect(siteChoices({ calls: false, gifs: true, registration: 'open' })).toEqual({
      calls: false,
      gifs: true,
    })
    const p2p = p2pSiteChoices({ calls: false })
    expect(p2p.calls).toBe(true)
    expect(p2p.gifs).toBe(true)
  })
})
