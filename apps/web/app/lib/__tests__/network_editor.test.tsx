import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { NetworkEditor } from '../../components/network_editor'
import type { Invoke } from '../platform/desktop'
import { network, newHop, proxyTag, settingsError, type ProxySettings } from '../platform/network'

const base: ProxySettings = {
  v: 1,
  mode: 'direct',
  chain: [],
  rules: [],
  paused: false,
  pac: null,
  previewsThroughProxy: false,
}

const html = (initial: ProxySettings, systemOnly = false) =>
  renderToStaticMarkup(
    <NetworkEditor
      initial={initial}
      state={{
        settings: initial,
        held: initial.paused ? 'paused' : null,
        enabled: initial.mode !== 'direct',
        systemOnly,
      }}
    />
  )

describe('Device proxy editor', () => {
  test('delivers a replacement credential to the keychain under a fresh ID only', async () => {
    const first = { ...newHop('http'), user: 'proxy-user', host: 'proxy.example' }
    const second = { ...newHop(), host: 'other.example' }
    const draft: ProxySettings = { ...base, mode: 'chain', chain: [first, second] }
    const fixture = 'example credential'
    const calls: unknown[] = []
    const call: Invoke = async <T,>(cmd: string, args?: unknown) => {
      calls.push([cmd, args])
      return {} as T
    }
    await network.save(draft, id => (id === first.id ? fixture : undefined), call)
    const [cmd, { settings, secrets }] = calls[0] as [
      string,
      { settings: ProxySettings; secrets: Record<string, string> },
    ]
    expect(cmd).toBe('network_save')
    const id = settings.chain[0].id
    expect(id).toMatch(/^[a-f0-9]{32}$/)
    expect(id).not.toBe(first.id)
    expect(settings.chain[1]).toEqual(second)
    expect(secrets).toEqual({ [id]: fixture })
    expect(JSON.stringify(settings)).not.toContain(fixture)
    await network.save(draft, () => '', call)
    await network.pause(true, call)
    expect(calls.slice(1)).toEqual([
      ['network_save', { settings: draft, secrets: {} }],
      ['network_pause', { paused: true }],
    ])
  })
  test('does not save an empty chain, out-of-range ports or a catch-all exception', () => {
    expect(settingsError({ ...base, rules: [{ host: '.example', use: 'chain' }] })).not.toBeNull()
    expect(
      settingsError({ ...base, chain: [{ ...newHop(), host: 'a', port: 65536 }] })
    ).not.toBeNull()
    expect(settingsError({ ...base, rules: [{ use: 'direct' }] })).not.toBeNull()
    const tag = proxyTag('a@chat.example', 'identity1')
    expect(tag).toEqual({ kind: 'identity', id: 'a@chat.example/identity1' })
    expect(settingsError({ ...base, rules: [{ tag, use: 'system' }] })).toBeNull()
  })
  test('the direct view has one scroll owner and no unnecessary fields', () => {
    const page = html(base)
    expect(page).toContain('Hold all traffic now')
    expect(page).toContain('Add a proxy')
    expect(page).toContain('Add an exception')
    expect(page).not.toContain('type="password"')
    expect(page).not.toContain('overflow-y-auto')
    expect(page).toContain('Link previews through this proxy')
  })
  test('chain entries have unique groups, masked secrets and a warning about local DNS', () => {
    const chain = [
      { ...newHop(), host: 'first.test', user: 'a', remoteDns: false },
      { ...newHop('http'), host: 'second.test' },
    ]
    const page = html({ ...base, mode: 'chain', chain, paused: true })
    for (const label of [
      'First proxy',
      'Second proxy',
      'Remove first proxy',
      'Remove second proxy',
    ])
      expect(page).toContain('aria-label="' + label + '"')
    expect(page).toContain('type="password"')
    expect(page).toContain('autoComplete="new-password"')
    const proxy = page.slice(
      page.indexOf('aria-label="First proxy"'),
      page.indexOf('aria-label="Second proxy"')
    )
    expect(proxy).toContain('@container')
    expect(proxy).toMatch(/class="grid [^"]*grid-cols-1 [^"]*items-start [^"]*@md:grid-cols-2/)
    expect(page).toContain('Name lookups leave this device directly')
    expect(page).toContain('Resume')
    expect(page).not.toContain('Add a second proxy')
    expect(page).not.toContain('Shadowsocks')
  })
  test('system-only webviews disclose the limitation and offer no unusable editor', () => {
    const page = html(base, true)
    expect(page).toContain('Set exceptions in your system settings')
    expect(page).not.toContain('Add an exception')
    expect(page).not.toContain('Add a proxy')
  })
})
