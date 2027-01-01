import { expect, test } from 'bun:test'
import { decodeEnvelope, encodeEnvelope } from '@rchat/plugin/protocol'
import { renderToStaticMarkup as html } from 'react-dom/server'
import { RequiredPlugin } from '../../components/apps/required_plugin'
import { PluginList } from '../../components/settings/plugin_list'
import { PluginManagerSection } from '../../components/settings/plugins'
import { readAppDefinition } from '../apps/builder'
import type { AppClient, InstalledApp } from '../apps/installed'
import { connectRequiredPlugin, pluginServices, requiredPluginState } from '../apps/required_plugin'
import { appTemplates } from '../apps/templates'
import { ManualTime } from '../clock'
import { AccountProvider } from '../client/react'
import { digestHex } from '../packages/signature'
import { device, setDeviceStore } from '../platform'
import { createViewing } from '../viewing'
import {
  installPluginPackage,
  installedPlugin,
  PLUGIN_STORE_KEY,
  pluginStore,
  setPluginEnabled,
} from '../plugins/registry'
import { createPluginStore } from '../plugins/store'
import { archive, inspection, pluginFiles } from './helpers/plugin_package'
import { testAccount } from './test_account'

const requirement = {
  id: 'translate',
  version: '1.x',
  reason: 'Translate notes',
  repo: 'https://plugins.invalid/file',
}
function workspace(optional = false): InstalledApp {
  return {
    id: 42,
    revision: 3,
    state: 'on',
    server: 'club',
    can_manage: false,
    definition: { ...appTemplates[0], requires: { plugin: { ...requirement, optional } } },
  }
}

const bytes = (overrides: Record<string, unknown> = {}) =>
  archive(
    pluginFiles({
      permissions: { required: ['ui:slots'], optional: [] },
      exports: { services: ['app'] },
      ...overrides,
    })
  )
const local = (overrides?: Record<string, unknown>) => new Blob([new Uint8Array(bytes(overrides))])
const display = { view: { type: 'text', text: 'Opened' } } as const
type Host = Parameters<typeof connectRequiredPlugin>[0]

function fixture() {
  const values = new Map<string, string>()
  const files = new Map<string, Blob>()
  const clock = new ManualTime()
  const viewing = createViewing({ origin: '', scoped: key => key })
  const target = { key: 'club-42', name: 'Board', kind: 'app' as const, sensitive: false }
  viewing.approveAppVisit(target, false)
  const lifetime = new AbortController()
  const log: string[] = []
  const requests: unknown[] = []
  const writes: unknown[] = []
  const calls: unknown[] = []
  const replies: unknown[] = []
  const host: Host = {
    app: workspace(),
    service: 'app',
    clock,
    target,
    viewing,
    closed: lifetime.signal,
    allowed: () => true,
    currentApp: async () => true,
    signals: () => true,
    records: {
      async get(app, record) {
        calls.push(['get', app, record])
        return { id: record, values: { title: 'Visible' } }
      },
      async query(app, query) {
        calls.push(['query', app, query.collection])
        return { records: [], more: false, cursor: null }
      },
      async write(app, edits) {
        writes.push([app, edits])
        return { records: [], ids: {} }
      },
      async signal(app, name, data) {
        writes.push([app, name, data])
      },
    },
    device: {
      read: key => values.get(key) ?? null,
      write(key, value) {
        if (value === null) values.delete(key)
        else values.set(key, value)
        return true
      },
    },
    archives: {
      async get(key) {
        return files.get(key) ?? null
      },
      async remove(key) {
        files.delete(key)
      },
      async put(key, file, live) {
        if (!live || live()) files.set(key, file)
      },
    },
    inspection: { ...inspection, source: null },
    permissions: q => {
      log.push('permissions')
      q.accept([])
    },
    consent: q => {
      log.push(q.change?.op ?? 'consent')
      q.accept([])
    },
    workerFactory(_source, id) {
      log.push('worker:' + id)
      let port: MessagePort
      return {
        postMessage(message) {
          port = (message as { port: MessagePort }).port
          port.onmessage = event => {
            const envelope = decodeEnvelope(event.data)
            requests.push([envelope.op, envelope.body])
            port.postMessage(
              encodeEnvelope({
                id: envelope.id,
                op: 'reply',
                body: { ok: true, value: replies.shift() ?? display },
                parts: [],
              })
            )
          }
          port.start()
        },
        terminate() {
          log.push('terminate')
          port.close()
        },
      }
    },
  }
  return { host, log, files, clock, lifetime, viewing, calls, writes, requests, replies }
}

test('plugin-free workspaces render directly, only an optional absent plugin allows fallback', () => {
  const account = testAccount('alice')
  const render = (app: InstalledApp) =>
    html(
      <AccountProvider session={account}>
        <RequiredPlugin app={app} client={{} as AppClient}>
          Ordinary pages
        </RequiredPlugin>
      </AccountProvider>
    )
  expect(render({ ...workspace(), definition: appTemplates[0] })).toBe('Ordinary pages')
  expect(render(workspace())).toContain('Required plugin')
  expect(render(workspace())).not.toContain('Ordinary pages')
  expect(render(workspace(true))).toContain('Ordinary pages')
  expect(render(workspace())).not.toContain('href=')
})

test('in-app plugin controls show only this installation and keep removal available when blocked', async () => {
  const { host } = fixture()
  const previous = device()
  setDeviceStore(host.device)
  try {
    await installPluginPackage(bytes(), host)
    await installPluginPackage(bytes({ id: 'another-plugin' }), host)
    setPluginEnabled(requirement.id, false, host)
    const controls = html(<PluginList only={requirement.id} blocked />)
    expect(controls).toContain(requirement.id)
    expect(controls).not.toContain('another-plugin')
    expect(controls).toContain('Enable plugin')
    expect(controls).toContain('disabled')
    expect(controls).toContain('Remove')
    expect(html(<PluginList blocked={false} />)).toContain('another-plugin')
  } finally {
    setDeviceStore(previous)
  }
})

test('the builder sizes plugin details by panel width and stays hidden when blocked', () => {
  const account = testAccount('alice')
  const render = () =>
    html(
      <AccountProvider session={account}>
        <PluginManagerSection />
      </AccountProvider>
    )
  const builder = render()
  expect(builder).toMatch(/grid-cols-1[^>]*@xs:grid-cols-2[^>]*@2xl:grid-cols-4/)
  expect(builder).toMatch(/JavaScript worker source<\/span><textarea/)
  expect(builder).toContain('Export JavaScript plugin')
  Object.assign(account.store.getInitialState(), {
    accountRules: {
      username: 'alice',
      session: account.lifetime.sessionMark(),
      value: { values: { plugins: false } },
    },
  })
  const blocked = render()
  expect(blocked).toContain('Plugins are off for your account')
  expect(blocked).not.toContain('Export JavaScript plugin')
  expect(blocked).not.toContain('Rust builds')
})

test('a reviewed local package is retained and re-inspected, with fresh consent on each open', async () => {
  const { host, log, requests, clock } = fixture()
  expect(requiredPluginState(requirement, host)).toBe('missing')
  await expect(connectRequiredPlugin(host)).rejects.toThrow()
  expect(log).toEqual([])
  const first = await connectRequiredPlugin(host, local())
  expect(log).toEqual(['permissions', 'consent', 'worker:translate'])
  expect(first.view).toEqual(display.view)
  expect(requests).toEqual([['service.invoke', { service: 'app', input: { event: 'open' } }]])
  expect(requiredPluginState(requirement, host)).toBe('installed')
  first.controls.stop()
  expect(clock.pending).toBe(0)
  const next = await connectRequiredPlugin(host)
  expect(log).toEqual([
    'permissions',
    'consent',
    'worker:translate',
    'terminate',
    'permissions',
    'consent',
    'worker:translate',
  ])
  next.stop()
  expect(clock.pending).toBe(0)
})

test('an installed JavaScript worker answers the real host over its private port', async () => {
  const { host } = fixture()
  delete host.workerFactory
  const response = encodeEnvelope({
    op: 'reply',
    id: 1,
    body: { ok: true, value: display },
    parts: [],
  })
  const worker = new TextEncoder().encode(`
    addEventListener("message", event => {
      const port = event.data.port
      port.onmessage = ({data}) => {
        const op = new TextDecoder().decode(data.subarray(12, 12 + data[1]))
        if (op !== "service.invoke") throw new Error("unexpected operation")
        port.postMessage(new Uint8Array(${JSON.stringify([...response])}))
      }
      port.start()
    })
  `)
  const entries = pluginFiles({
    permissions: { required: ['ui:slots'], optional: [] },
    exports: { services: ['app'] },
    files: { 'worker.js': digestHex(worker) },
  })
  entries[1][1] = worker
  await installPluginPackage(archive(entries), host)
  const connected = await connectRequiredPlugin(host)
  try {
    expect(connected.view).toEqual(display.view)
  } finally {
    connected.stop()
  }
})

test('withdrawing a panel grant during a real worker read closes the surface and requires reapproval', async () => {
  const { host, clock, log, files } = fixture()
  delete host.workerFactory
  const replies = [display, { request: { op: 'get', record: 'card' } }, display].map(
    (value, index) => [
      ...encodeEnvelope({ op: 'reply', id: index + 1, body: { ok: true, value }, parts: [] }),
    ]
  )
  const worker = new TextEncoder().encode(`
    addEventListener('message', ({ data: { port } }) => {
      const replies = ${JSON.stringify(replies)}
      port.onmessage = () => port.postMessage(new Uint8Array(replies.shift()))
      port.start()
    })
  `)
  const entries = pluginFiles(
    {
      permissions: { required: ['ui:slots'], optional: [] },
      exports: { services: ['app'] },
      files: { 'worker.js': digestHex(worker) },
    },
    crypto.getRandomValues(new Uint8Array(32))
  )
  entries[1][1] = worker
  const open = await connectRequiredPlugin(host, new Blob([new Uint8Array(archive(entries))]))
  const store = pluginStore(host)
  const requested = Promise.withResolvers<AbortSignal>()
  const reply = Promise.withResolvers<unknown>()
  host.records.get = async (_app, _id, signal) => {
    requested.resolve(signal)
    return reply.promise
  }
  try {
    expect(open.view).toEqual(display.view)
    const action = open.action('read').then(
      () => 'rendered',
      () => 'closed'
    )
    const signal = await requested.promise
    expect(signal.aborted).toBe(false)
    expect(store.setGrants(requirement.id, [])).toBe(true)
    clock.advance(1000)
    expect(signal.aborted).toBe(true)
    reply.resolve({ title: 'Late result' })
    expect(await action).toBe('closed')
    expect(open.controls.snapshot().status).toBe('closed')
    expect(requiredPluginState(requirement, host)).toBe('ungranted')
    await expect(connectRequiredPlugin(host)).rejects.toThrow()
    expect(store.setGrants(requirement.id, ['ui:slots'])).toBe(true)
    const reopened = await connectRequiredPlugin(host)
    try {
      expect(reopened.view).toEqual(display.view)
      expect(log).toEqual(['permissions', 'consent', 'permissions', 'consent'])
      expect(files.size).toBe(1)
      expect(store.remove(requirement.id)).toBe(true)
      expect(files.size).toBe(0)
      clock.advance(1000)
      expect(reopened.controls.snapshot().status).toBe('closed')
      expect(requiredPluginState(requirement, host)).toBe('missing')
      await expect(connectRequiredPlugin(host)).rejects.toThrow()
    } finally {
      reopened.stop()
    }
  } finally {
    reply.resolve(null)
    open.stop()
  }
  expect(clock.pending).toBe(0)
})

test('restoring a missing package by exact digest preserves the original installation', async () => {
  const { host, files } = fixture()
  const original = await installPluginPackage(bytes(), {
    device: host.device,
    inspection,
    now: () => 200,
  })
  expect(files.size).toBe(0)
  const restored = await connectRequiredPlugin(host, local())
  expect(files.size).toBe(1)
  expect(installedPlugin(requirement.id, host)).toEqual(original.record)
  restored.stop()
})

test('the selected plugin page is a manifest export, never an arbitrary service', async () => {
  const { host, log, requests } = fixture()
  host.app.definition.pages = [
    { route: '/translate', title: 'Dictionary', view: { c: 'plugin', surface: 'lookup' } },
  ]
  host.app.definition = readAppDefinition(JSON.stringify(host.app.definition))
  expect(host.app.definition.requires?.plugin?.id).toBe('translate')
  expect(pluginServices(host.app)).toEqual(['lookup'])
  await expect(connectRequiredPlugin(host, local())).rejects.toThrow()
  host.service = 'lookup'
  await expect(connectRequiredPlugin(host, local())).rejects.toThrow()
  expect(log).toEqual([])
  const session = await connectRequiredPlugin(host, local({ exports: { services: ['lookup'] } }))
  expect(requests[0]).toEqual(['service.invoke', { service: 'lookup', input: { event: 'open' } }])
  session.stop()
})

test('an installation changed during review cannot be replaced or activated', async () => {
  const { host, log, clock } = fixture()
  await installPluginPackage(bytes(), host)
  host.consent = q => {
    setPluginEnabled(requirement.id, false, host)
    q.accept([])
  }
  await expect(connectRequiredPlugin(host, local())).rejects.toThrow()
  expect(log).not.toContain('worker:translate')
  expect(installedPlugin(requirement.id, host)?.enabled).toBe(false)
  expect(clock.pending).toBe(0)
})

test('wrong identity, range, missing permissions and unresolved dependencies never start a worker', async () => {
  for (const rejected of [
    { id: 'other-id' },
    { version: '2.0.0' },
    { version: '1.2.0-rc.1' },
    { permissions: { required: [], optional: ['ui:slots'] } },
    { depends: { other: '1.0.0' } },
  ]) {
    const { host, log, clock } = fixture()
    await expect(connectRequiredPlugin(host, local(rejected))).rejects.toThrow()
    expect(log).toEqual([])
    expect(installedPlugin('translate', host)).toBeNull()
    expect(clock.pending).toBe(0)
  }
})

test('disabled, incompatible, changed, or revoked installations are never substituted by selected files', async () => {
  const { host, files, log } = fixture()
  await installPluginPackage(bytes(), host)
  const store = () => createPluginStore(host.device, PLUGIN_STORE_KEY)
  setPluginEnabled('translate', false, host)
  expect(requiredPluginState(requirement, host)).toBe('disabled')
  await expect(connectRequiredPlugin(host, local())).rejects.toThrow()
  setPluginEnabled('translate', true, host)
  store().setGrants('translate', [])
  expect(requiredPluginState(requirement, host)).toBe('ungranted')
  await expect(connectRequiredPlugin(host, local())).rejects.toThrow()
  store().setGrants('translate', ['ui:slots'])
  expect(requiredPluginState({ ...requirement, version: '1.2.1' }, host)).toBe('incompatible')
  expect(requiredPluginState({ ...requirement, version: '>=1.1.0, <1.3.0' }, host)).toBe(
    'installed'
  )
  for (const key of files.keys()) files.set(key, local({ name: 'Tampered' }))
  await expect(connectRequiredPlugin(host)).rejects.toThrow()
  files.clear()
  await expect(connectRequiredPlugin(host)).rejects.toThrow(/original installed package/)
  await expect(connectRequiredPlugin(host, local({ version: '1.2.1' }))).rejects.toThrow()
  expect(log).toEqual([])
})

test('declining either prompt and losing viewing or account permission during consent fail closed', async () => {
  for (const stage of ['permission', 'consent', 'account', 'visit']) {
    const { host, viewing, log, files } = fixture()
    if (stage === 'permission') host.permissions = q => q.cancel()
    else
      host.consent = q => {
        if (stage === 'visit') viewing.leaveAppVisit()
        if (stage === 'account') host.allowed = () => false
        if (stage === 'consent') q.cancel()
        else q.accept([])
      }
    await expect(connectRequiredPlugin(host, local())).rejects.toThrow()
    expect(log).not.toContain('worker:translate')
    expect(files.size).toBe(0)
    expect(installedPlugin(requirement.id, host)).toBeNull()
  }
})

test('the worker can only request scoped reads, click-authorized writes and confirmed deletes', async () => {
  const { host, log, requests, calls, replies, writes } = fixture()
  replies.push({ request: { op: 'page', query: 'cards', params: {} } })
  const live = await connectRequiredPlugin(host, local())
  expect(calls).toEqual([['query', 42, 'cards']])
  expect(requests[1]).toEqual([
    'service.invoke',
    {
      service: 'app',
      input: {
        event: 'response',
        result: {
          ok: true,
          data: { records: [], more: false, cursor: null },
        },
      },
    },
  ])
  const ask = async (request: unknown) => {
    replies.push({ request })
    await live.action('save')
  }
  const create = { op: 'create', collection: 'cards', values: { title: 'Card' } }
  await ask(create)
  expect(writes).toEqual([])
  live.controls.allow()
  await ask({ ...create, app: 7 })
  await ask({ op: 'get', record: 'rec', account: 'other' })
  await ask({ op: 'signal', kind: 'refresh', values: {} })
  await ask({ op: 'grant', record: 'rec', who: 'u:bob', privilege: 'edit' })
  expect(writes).toEqual([])
  expect(calls).toHaveLength(1)
  await ask({ op: 'get', record: 'rec' })
  expect(calls.at(-1)).toEqual(['get', 42, 'rec'])
  await ask(create)
  await ask({ op: 'delete', record: 'rec', version: 8 })
  expect(writes).toEqual([
    [42, [create]],
    [42, [{ op: 'delete', id: 'rec', version: 8 }]],
  ])
  expect(log).toContain('delete')
  expect(live.controls.snapshot().changes).toBe(2)
  live.stop()
})

test('an action receives its eighth workspace result and can draw a view, but cannot send a ninth request', async () => {
  const { host, requests, replies, calls, writes } = fixture()
  const live = await connectRequiredPlugin(host, local())
  live.controls.allow()
  const read = { request: { op: 'get', record: 'card' } }
  const create = { op: 'create', collection: 'cards', values: { title: 'Card' } }
  replies.push(...Array(7).fill(read), { request: create })
  expect(await live.action('save')).toEqual(display.view)
  expect(requests.at(-1)).toEqual([
    'service.invoke',
    { service: 'app', input: { event: 'response', result: { ok: true, data: null } } },
  ])
  expect(calls).toHaveLength(7)
  expect(writes).toEqual([[42, [create]]])
  replies.push(...Array(8).fill(read), { request: create })
  await expect(live.action('save')).rejects.toThrow()
  expect(calls).toHaveLength(15)
  expect(writes).toHaveLength(1)
  expect(live.controls.snapshot().status).toBe('closed')
})

test('switching accounts, revocation or losing viewing stops active dispatch', async () => {
  for (const stage of ['switch', 'disable', 'revoke', 'view', 'policy']) {
    const { host, log, lifetime, clock, viewing } = fixture()
    const live = await connectRequiredPlugin(host, local())
    if (stage === 'switch') lifetime.abort()
    if (stage === 'disable') setPluginEnabled(requirement.id, false, host)
    if (stage === 'revoke') createPluginStore(host.device, PLUGIN_STORE_KEY).remove(requirement.id)
    if (stage === 'view') viewing.leaveAppVisit()
    if (stage === 'policy') host.allowed = () => false
    clock.advance(1000)
    expect(live.controls.snapshot().status).toBe('closed')
    expect(log.at(-1)).toBe('terminate')
    await expect(live.action('save')).rejects.toThrow()
    expect(clock.pending).toBe(0)
  }
})

test('service replies cannot render scriptable content or an unbounded loop', async () => {
  for (const bad of [
    { view: { type: 'html', html: '<script>bad()</script>' } },
    { view: { type: 'text', text: 'x', on: 'open' } },
    { request: { op: 'get', record: 'rec' } },
  ]) {
    const { host, log, replies, clock } = fixture()
    replies.push(...Array(9).fill(bad))
    await expect(connectRequiredPlugin(host, local())).rejects.toThrow()
    expect(log.at(-1)).toBe('terminate')
    expect(clock.pending).toBe(0)
  }
})

test('an app upgrade closes the session before a plugin can commit to the replacement', async () => {
  const { host, replies, writes } = fixture()
  const live = await connectRequiredPlugin(host, local())
  live.controls.allow()
  host.currentApp = async () => false
  replies.push({ request: { op: 'delete', record: 'card', version: 2 } })
  expect(
    await live.action('remove').then(
      () => false,
      () => true
    )
  ).toBe(true)
  expect(writes).toEqual([])
  expect(live.controls.snapshot().status).toBe('closed')
})

test('a revoked installation never receives the result of a pending read', async () => {
  const { host, replies, requests } = fixture()
  const live = await connectRequiredPlugin(host, local())
  host.records.get = async () => {
    setPluginEnabled(requirement.id, false, host)
    return { secret: 'late data' }
  }
  replies.push({ request: { op: 'get', record: 'card' } })
  expect(
    await live.action('load').then(
      () => false,
      () => true
    )
  ).toBe(true)
  expect(requests).toHaveLength(2)
  expect(live.controls.snapshot().status).toBe('closed')
})

test('a revision change during a read closes the old plugin before returning any records', async () => {
  for (const op of ['get', 'page']) {
    const { host, replies, requests, clock } = fixture()
    const live = await connectRequiredPlugin(host, local())
    const changed = async () => {
      host.currentApp = async () => false
      return { records: [], more: false, cursor: null }
    }
    host.records.get = changed
    host.records.query = changed
    replies.push({
      request: op === 'get' ? { op, record: 'card' } : { op, query: 'cards', params: {} },
    })
    const refused = await live.action('load').then(
      () => false,
      () => true
    )
    expect(refused).toBe(true)
    expect(requests).toHaveLength(2)
    expect(live.controls.snapshot().status).toBe('closed')
    expect(clock.pending).toBe(0)
  }
})

test('sending a declared signal needs both the plugin grant and current account policy', async () => {
  for (const granted of [false, true]) {
    const { host, replies, writes } = fixture()
    host.app.definition = {
      ...host.app.definition,
      signals: [{ name: 'refresh', fields: [], send: 'true', receive: 'true' }],
    }
    const required = granted ? ['ui:slots', 'signals'] : ['ui:slots']
    const live = await connectRequiredPlugin(
      host,
      local({ permissions: { required, optional: [] } })
    )
    live.controls.allow()
    const signal = { request: { op: 'signal', kind: 'refresh', values: {} } }
    host.signals = () => false
    replies.push(signal)
    await live.action('refresh')
    expect(writes).toEqual([])
    host.signals = () => true
    replies.push(signal)
    await live.action('refresh')
    expect(writes).toEqual(granted ? [[42, 'refresh', {}]] : [])
    live.stop()
  }
})

test('an app with outgoing changes displays the member preview and respects refusal', async () => {
  const { host, replies, writes } = fixture()
  const [cards] = host.app.definition.collections
  host.app.definition = {
    ...host.app.definition,
    collections: [{ ...cards, emits: [{ on: ['create'], link: 'destination' }] }],
  }
  const prompts: string[] = []
  host.consent = q => {
    if (!q.change) return q.accept([])
    prompts.push(...q.effects)
    q.cancel()
  }
  const live = await connectRequiredPlugin(host, local())
  live.controls.allow()
  replies.push({ request: { op: 'create', collection: 'cards', values: { title: 'Note' } } })
  await live.action('save')
  expect(prompts).toHaveLength(1)
  expect(writes).toEqual([])
  live.stop()
})
