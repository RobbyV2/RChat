import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { createStore } from 'zustand/vanilla'
import { MeshBudget, MeshPreview } from '../../components/mesh_budget'
import { MeshConsentForm } from '../../components/mesh_pairing'
import { MeshServerSetting } from '../../components/mesh_server'
import { MeshSettings } from '../../components/mesh_settings'
import { AccountProvider } from '../client/react'
import type { AccountSession } from '../client/session'
import { HostedServer } from '../place/place'
import {
  checkMeshNode,
  LICENSED,
  meshBudget,
  nodeRate,
  type MeshNode,
  type MeshRules,
} from '../mesh'

// Exercise UI decisions at the codec boundary. Packet sizes and compression
// are tested with the Rust codec in crates/network-wasm/src/mesh.rs.
const rules: MeshRules = {
  mesh_rate_secs: name => (name === 'LONG_FAST' ? 120 : undefined),
  mesh_text_budget: text => (text === 'invalid' ? undefined : Number(text)),
}

describe('mesh text budget', () => {
  test('an exact fit is valid, empty or refused input is invalid', () => {
    expect(meshBudget(rules, '0', null).fits).toBe(true)
    for (const text of ['', '  ', '-1', 'invalid'])
      expect(meshBudget(rules, text, null).fits).toBe(false)
    const shown = (text: string) =>
      renderToStaticMarkup(<MeshBudget rules={rules} text={text} reply={null} />)
    expect(shown('1')).toContain('1 byte left')
    expect(shown('-7')).toContain('7 bytes over')
    expect(shown('invalid')).toContain('Too long for mesh')
    expect(renderToStaticMarkup(<MeshPreview rules={rules} />)).toContain('Nothing will be sent')
  })

  test('passes the actual target to the codec and refuses imprecise identifiers', () => {
    const targets: string[] = []
    const codec = {
      ...rules,
      mesh_text_budget: (_: string, target: string) => targets.push(target),
    }
    for (const reply of [null, 'mesh', 'event', 128] as const) meshBudget(codec, 'Hi', reply)
    expect(() => meshBudget(codec, 'Hi', 2 ** 53)).toThrow('Invalid reply')
    expect(targets).toEqual(['', 'mesh', 'event', '128'])
  })
})

describe('mesh consent', () => {
  const node: MeshNode = { number: 42, isLicensed: false, preset: 'LONG_FAST', link: 'USB' }

  test('licensed, unknown or unsupported node details stop setup', () => {
    expect(() => nodeRate(rules, { ...node, isLicensed: true })).toThrow(LICENSED)
    expect(() => nodeRate(rules, { ...node, isLicensed: null })).toThrow('verify')
    expect(() => nodeRate(rules, { ...node, preset: 'unknown' })).toThrow('Unsupported')
    for (const number of [0, -1, 2.5, 0xffffffff, NaN])
      expect(() => nodeRate(rules, { ...node, number })).toThrow('Invalid node')
  })

  test('approval is bound to the inspected node and license state', () => {
    const consent = { addRchatChannel: true, okToMqtt: false } as const
    const check = (current: MeshNode) => checkMeshNode(rules, node, current, consent)
    expect(() => check({ ...node, number: 43 })).toThrow('changed')
    expect(() => check({ ...node, link: 'Bluetooth' })).toThrow('changed')
    expect(() => check({ ...node, isLicensed: true })).toThrow(LICENSED)
    expect(() =>
      checkMeshNode(rules, node, node, { ...consent, addRchatChannel: false as never })
    ).toThrow('Review')
  })

  test('the entry point is inert until requested and offers no account operations to guests', () => {
    const render = (guest: boolean) => {
      const store = createStore(() => ({ me: { username: 'ann' }, guest }))
      const session = { store, renderKey: 1 } as unknown as AccountSession
      return renderToStaticMarkup(
        <AccountProvider session={session}>
          <MeshSettings />
        </AccountProvider>
      )
    }
    expect(render(true)).toContain('Mesh needs an account')
    expect(render(true)).not.toContain('Manage mesh')
    expect(render(false)).toContain('Manage mesh')
    expect(render(false)).not.toContain('Disconnect')
  })

  test('server settings require local management rights and the same account', () => {
    const render = (manager: boolean, other = false) => {
      const store = createStore(() => ({
        me: {
          username: 'ann',
          is_site_admin: true,
          servers: [{ name: 'club', is_admin: manager }],
        },
        members: {},
        memberInfo: {},
        servers: {},
      }))
      const account = { store } as unknown as AccountSession
      const place = HostedServer.open(
        other ? ({ store } as unknown as AccountSession) : account,
        'club'
      )
      return renderToStaticMarkup(
        <AccountProvider session={account}>
          <MeshServerSetting place={place} />
        </AccountProvider>
      )
    }
    expect(render(false)).toBe('')
    expect(render(true, true)).toBe('')
    expect(render(true)).toContain('Review mesh access')
  })

  test('USB pairing describes the existing channel and requires a separate MQTT decision', () => {
    const render = (mqtt: boolean) =>
      renderToStaticMarkup(
        <MeshConsentForm
          node={{ ...node, link: 'USB' }}
          serialMqtt={mqtt}
          rate={nodeRate(rules, node)}
          spaces={[]}
          busy={false}
          cancel={() => {}}
          submit={() => {}}
        />
      )
    const off = render(false)
    expect(off).toContain('existing RChat channel')
    expect(off).toContain('Community gateway uploads are off')
    expect(off).not.toContain('Turns on ok_to_mqtt')
    const on = render(true)
    expect(on).toContain('already allows MQTT for all channels')
    expect(on).toContain('aria-checked="false"')
    expect(on).not.toContain('Setup adds')
  })

  test('consent discloses changes, leaves MQTT off and omits unknown observations', () => {
    const html = renderToStaticMarkup(
      <MeshConsentForm
        node={node}
        rate={nodeRate(rules, node)}
        spaces={[]}
        busy={false}
        cancel={() => {}}
        submit={() => {}}
      />
    )
    for (const text of [
      '!0000002a',
      '120 seconds',
      'RChat channel',
      'ok_to_mqtt',
      'which gateway',
      'name and position',
      'Cancel',
      'Set up',
    ])
      expect(html).toContain(text)
    expect(html).toContain('aria-checked="false"')
    expect(html).not.toContain('Nearest gateway')
    expect(html).not.toContain('Heard')
  })
})
