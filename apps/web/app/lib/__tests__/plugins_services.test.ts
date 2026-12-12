import { expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { Refused } from '../refusal'
import { permissionDesk, type GrantHost, type GrantPrompt } from '../plugins/grants'
import { decodeService, encodeService, servicePorts, type Packet } from '../plugins/services'
import { samplePlugin } from './helpers/plugin_package'

const setup = (platform: GrantHost['platform'] = { kind: 'web' }) => {
  const clock = new ManualTime()
  const questions: GrantPrompt[] = []
  const session = new AbortController()
  const connect = permissionDesk({
    platform,
    clock,
    scope: { kind: 'p2p', ended: session.signal },
    present: q => questions.push(q),
  })
  return { clock, questions, session, connect }
}

const pair = async () => {
  const a = await samplePlugin({ depends: { remote: '^1.1.0' } })
  const b = await samplePlugin({
    id: 'remote',
    name: 'Dictionary',
    exports: { services: ['lookup'] },
    permissions: { required: ['net:api.example.com'], optional: [] },
  })
  return { a, b }
}

test('review includes the connected plugins but each gets its own grants', async () => {
  const { a, b } = await pair()
  const { questions, session, connect } = setup()
  const result = connect(a, [b])
  const question = questions[0]
  expect(question.scope).toBe('p2p')
  expect(question.combined).toBe('Can read your messages and pass them on to api.example.com')
  expect(question.items.map(g => g.plugin.id)).toEqual([a.id, b.id])
  expect(question.accept([])).toBe(true)
  expect(question.accept([])).toBe(false)
  const grants = (await result)!
  expect(grants.has(b, 'read:messages')).toBe(false)
  expect(grants.has(b, 'net:api.example.com')).toBe(true)
  expect(grants.has(a, 'net:api.example.com')).toBe(false)
  expect(grants.has({ ...a }, 'read:messages')).toBe(false)
  expect(await connect(a, [b])).toBeNull()
  session.abort()
  expect(grants.has(b, 'net:api.example.com')).toBe(false)
  expect(servicePorts(grants, new ManualTime())).toBeNull()
})

test('dependencies and the identity of an inspected package are required before prompting', async () => {
  const { a, b } = await pair()
  const { questions, connect } = setup()
  const loop = await samplePlugin({ id: b.id, depends: { translate: '^1.0.0' } })
  const old = await samplePlugin({ id: b.id, version: '1.0.0' })
  for (const deps of [[], [loop], [old], [b, b], [{ ...b }]]) {
    const result = await connect(a, deps).catch((e: unknown) => e)
    expect(result instanceof Refused).toBe(true)
  }
  expect(questions).toHaveLength(0)
})

test('critical approval and the independent native decision are both required', async () => {
  const a = await samplePlugin({
    permissions: { required: ['clipboard:watch', 'clipboard:secrets'], optional: [] },
  })
  let mirrored = false
  const { connect, questions } = setup({
    kind: 'native',
    async confirm(items) {
      mirrored = items[0].plugin.hash === a.hash
      return false
    },
  })
  const result = connect(a, [])
  const q = questions[0]
  expect(q.accept(['translate/clipboard:watch'])).toBe(false)
  expect(q.accept(['translate/clipboard:watch', 'translate/clipboard:secrets'])).toBe(true)
  expect(await result).toBeNull()
  expect(mirrored).toBe(true)
})

test('a gesture belongs to one handler, one plugin and one request for five seconds', async () => {
  const { a, b } = await pair()
  const { connect, questions, clock } = setup()
  const result = connect(a, [b])
  questions[0].accept([])
  const grants = (await result)!
  const use = (token: string, handler = 'pick', p = a) =>
    grants.request(p, handler, token, ['read:encrypted'])
  const first = grants.gesture(a, 'pick')!
  expect(await use(first.token, 'copy')).toBe(false)
  expect(await use(first.token, 'pick', b)).toBe(false)
  first.end()
  expect(await use(first.token)).toBe(false)
  const expired = grants.gesture(a, 'pick')!
  clock.advance(5000)
  expect(await use(expired.token)).toBe(false)
  const token = grants.gesture(a, 'pick')!.token
  const request = use(token)
  expect(await use(token)).toBe(false)
  questions[1].cancel()
  expect(await request).toBe(false)
  expect(await use(grants.gesture(a, 'pick')!.token)).toBe(false)
  expect(questions).toHaveLength(2)
  clock.advance(86_400_000)
  const again = use(grants.gesture(a, 'pick')!.token)
  expect(questions[2].combined?.includes('api.example.com')).toBe(true)
  expect(questions[2].accept([])).toBe(false)
  questions[2].accept(['translate/read:encrypted'])
  expect(await again).toBe(true)
  expect(grants.has(a, 'read:encrypted')).toBe(true)
  grants.stop()
})

test('a change of profile dismisses a pending approval', async () => {
  const plugin = await samplePlugin()
  const { session, connect, questions } = setup()
  const result = connect(plugin, [])
  session.abort()
  expect(questions[0].signal.aborted).toBe(true)
  expect(questions[0].accept([])).toBe(false)
  expect(await result).toBeNull()
})

const receive = (port: MessagePort) =>
  new Promise<Packet>((resolve, reject) => {
    port.onmessage = event => {
      port.onmessage = null
      const packet = decodeService(event.data)
      if (packet) resolve(packet)
      else reject(new Error('Invalid service reply'))
    }
  })

const send = (port: MessagePort, id: number, body: Packet['body']) => {
  const bytes = encodeService({ id, body })
  port.postMessage(bytes, [bytes])
}

test('ports exchange only a named service call and its answer, with timeout and cleanup', async () => {
  const { a, b } = await pair()
  const { connect, clock, questions } = setup()
  const result = connect(a, [b])
  questions[0].accept([])
  const grants = (await result)!
  const bind = servicePorts(grants, clock)!
  const caller = bind(a)!
  const provider = bind(b)!
  try {
    expect(servicePorts(grants, clock)).toBeNull()
    expect(bind(a)).toBeNull()
    expect(bind({ ...a })).toBeNull()
    const call = { op: 'call', plugin: b.id, service: 'lookup', input: 'hello' } as const
    const request = receive(provider)
    const answer = receive(caller)
    send(caller, 15, call)
    const item = await request
    expect(item.body).toEqual({ op: 'invoke', service: 'lookup', input: 'hello' })
    send(caller, item.id, { op: 'result', output: 'forged' })
    send(provider, item.id, { op: 'result', output: 'hola' })
    expect(await answer).toEqual({ id: 15, body: { op: 'result', output: 'hola' } })

    const denied = receive(caller)
    send(caller, 16, { ...call, service: 'save' })
    expect(await denied).toEqual({ id: 16, body: { op: 'denied' } })
    const next = receive(provider)
    const timeout = receive(caller)
    send(caller, 17, call)
    await next
    clock.advance(5000)
    expect(await timeout).toEqual({ id: 17, body: { op: 'denied' } })
  } finally {
    grants.stop()
    caller.close()
    provider.close()
  }
  expect(clock.pending).toBe(0)
})

test('service envelopes have an exact length and schema', () => {
  const data = encodeService({ id: 2, body: { op: 'denied' } })
  expect(decodeService(data.slice(0, -1))).toBeNull()
  expect(decodeService({ op: 'denied' })).toBeNull()
  const extra = { op: 'denied', account: 'another' } as const
  expect(decodeService(encodeService({ id: 3, body: extra }))).toBeNull()
  expect(() =>
    encodeService({ id: 1, body: { op: 'result', output: 'x'.repeat(1024 ** 2) } })
  ).toThrow()
})

test('a dependent permission upgrade expires prior gestures and consent before taking effect', async () => {
  const root = await samplePlugin({ depends: { remote: '^1.1.0' } })
  const dependency = await samplePlugin({
    id: 'remote',
    permissions: { required: [], optional: ['net:api.example.com'] },
  })
  const { connect, questions } = setup()
  const pending = connect(root, [dependency])
  questions[0].accept([])
  const grants = (await pending)!
  const before = grants.revision
  const previous = grants.gesture(root, 'pick')!
  const action = grants.gesture(dependency, 'request')!
  const request = grants.request(dependency, 'request', action.token, ['net:api.example.com'])
  let visible = false
  before.addEventListener('abort', () => {
    visible = grants.has(dependency, 'net:api.example.com')
  })
  expect(questions[1].addsEgress).toBe(true)
  questions[1].accept([])
  expect(await request).toBe(true)
  expect(before.aborted).toBe(true)
  expect(visible).toBe(false)
  expect(grants.revision.aborted).toBe(false)
  expect(grants.consume(root, 'pick', previous.token)).toBe(false)
  expect(grants.has(dependency, 'net:api.example.com')).toBe(true)
  grants.stop()
  expect(grants.revision.aborted).toBe(true)
})

test('an unanswered native question releases on logout and cannot revive its grants', async () => {
  const plugin = await samplePlugin()
  let answer!: (allow: boolean) => void
  const { session, questions, connect } = setup({
    kind: 'native',
    confirm: () =>
      new Promise(resolve => {
        answer = resolve
      }),
  })
  const result = connect(plugin, [])
  questions[0].accept([])
  await Promise.resolve()
  session.abort()
  expect(await result).toBeNull()
  answer(true)
  expect(await connect(plugin, [])).toBeNull()
})

test('a write-only clipboard request cannot bypass the native mirror', async () => {
  const writer = await samplePlugin({
    permissions: { required: ['clipboard:write'], optional: [] },
  })
  let asked = false
  const { connect, questions } = setup({
    kind: 'native',
    async confirm(items) {
      asked =
        items.length === 1 &&
        items[0].plugin === writer &&
        items[0].permissions[0].perm === 'clipboard:write'
      return false
    },
  })
  const session = connect(writer, [])
  expect(questions[0].accept([])).toBe(true)
  expect(await session).toBeNull()
  expect(asked).toBe(true)
})
