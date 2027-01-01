import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Coedit } from '../../components/apps/coedit'
import { ApiError } from '../api'
import { ops } from '../api/gen'
import type { AppRecord } from '../apps/installed'
import { coeditSession, type CoeditSource } from '../apps/coedit'
import { coeditSource } from '../apps/coedit_api'
import { mergeText, textChange } from '../apps/coedit_merge'
import { AccountProvider } from '../client/react'
import { ManualTime } from '../clock'
import { drain } from './fixtures'
import { testAccount } from './test_account'

const reply = (version: number, value: Body['value']) => ({
  version,
  value,
  base: 'opaque-' + version,
  vector: 'vector_' + version,
  reset: false,
  state: 'state',
  update: 'update',
})
type Response = Awaited<ReturnType<CoeditSource['read']>>
type Body = Parameters<CoeditSource['write']>[1]

function setup() {
  const time = new ManualTime()
  const session = new AbortController()
  const calls: Body[] = []
  const readSignals: AbortSignal[] = []
  const writeSignals: AbortSignal[] = []
  const api: CoeditSource = {
    read: async () => result.remote,
    write: async (_, body) => (result.remote = reply(body.version + 1, body.value)),
  }
  const source: CoeditSource = {
    read(signal, vector) {
      readSignals.push(signal)
      return api.read(signal, vector)
    },
    write(signal, body) {
      calls.push(body)
      writeSignals.push(signal)
      return api.write(signal, body)
    },
  }
  let changes = 0
  const editor = coeditSession({
    source,
    time,
    session: session.signal,
    onSaved: () => {
      changes++
    },
  })
  const result = {
    time,
    api,
    editor,
    session,
    calls,
    readSignals,
    writeSignals,
    remote: reply(1, 'left middle right'),
    state: editor.store.getState,
    changes: () => changes,
    async open() {
      const stop = editor.connect()
      await drain()
      return stop
    },
  }
  return result
}

test('disjoint text edits commute, preserve Unicode, and ambiguous overlapping edits require review', () => {
  expect(textChange('a🐈z', 'a🐟z')).toEqual({ start: 1, end: 3, text: '🐟' })
  expect(textChange('a😀z', 'a\u{1fa00}z')).toEqual({ start: 1, end: 3, text: '\u{1fa00}' })
  for (const [base, mine, theirs, answer] of [
    ['one two three', 'ONE two three', 'one two THREE', 'ONE two THREE'],
    ['🌱 walk 🐈', '🌼 walk 🐈', '🌱 walk 🐟', '🌼 walk 🐟'],
    ['abc', '-abc', 'abc!', '-abc!'],
    ['abc', 'ac', 'abc!', 'ac!'],
    ['abc', 'ABC', 'ABC', 'ABC'],
    ['abc', 'abc', '', ''],
  ]) {
    expect(mergeText(base, mine, theirs)).toBe(answer)
    expect(mergeText(base, theirs, mine)).toBe(answer)
  }
  for (const [base, mine, theirs] of [
    ['ab', 'a1b', 'a2b'],
    ['abc', 'axc', 'ayc'],
    ['abc', '', 'abz'],
    ['aaa', 'aa', 'baa'],
    ['🍎', '🍊', '🍉'],
    ['', 'one', 'two'],
  ])
    expect(mergeText(base, mine, theirs)).toBeNull()
})

test('generated operations use the captured account and bind the exact path, since vector and original base', async () => {
  const account = testAccount('blank')
  account.store.setState(s => ({ guest: false, settings: { ...s.settings, workspace_apps: true } }))
  const path = { app: 34, rec: 'document', field: 'body' }
  const transport = coeditSource(account, path)
  const calls: {
    op: unknown
    args: { signal: AbortSignal; path: unknown; body?: Body; query?: unknown }
  }[] = []
  account.api.call = (async (op: unknown, args: (typeof calls)[number]['args']) => {
    calls.push({ op, args })
    return reply(8, 'text')
  }) as typeof account.api.call
  const controller = new AbortController()
  await transport.read(controller.signal, 'previous')
  const body = { version: 7, value: 'edited', base: 'server-issued' }
  await transport.write(controller.signal, body)
  expect(calls[0].op).toBe(ops.doc_state)
  expect(calls[0].args).toMatchObject({ path, query: { since: 'previous' } })
  expect(calls[1].op).toBe(ops.doc_edit)
  expect(calls[1].args).toMatchObject({ path, body })
  account.lifetime.endSession()
  expect(calls.every(c => c.args.signal.aborted)).toBe(true)
  expect(() => transport.write(controller.signal, body)).toThrow()
  expect(calls).toHaveLength(2)
})

test('polling and debounced saves refresh the base before writing, then adopt the returned revision', async () => {
  const s = setup()
  const stop = await s.open()
  s.editor.edit('Left middle right')
  s.time.advance(500)
  s.editor.edit('LEFT middle right')
  s.time.advance(699)
  await drain()
  expect(s.calls).toHaveLength(0)
  s.remote = reply(2, 'left middle RIGHT')
  s.time.advance(1)
  await drain()
  expect(s.calls).toEqual([{ version: 2, value: 'LEFT middle RIGHT', base: 'opaque-2' }])
  expect(s.state()).toMatchObject({
    draft: 'LEFT middle RIGHT',
    latest: 'LEFT middle RIGHT',
    version: 3,
    dirty: false,
  })
  s.remote = reply(4, 'polled changes')
  s.time.advance(3000)
  await drain()
  expect(s.state().draft).toBe('polled changes')
  s.editor.edit('next')
  await s.editor.save()
  expect(s.calls.at(-1)).toMatchObject({ version: 4, base: 'opaque-4', value: 'next' })
  stop()
  expect(s.time.pending).toBe(0)
})

test('a server-side merge during a write preserves later keystrokes and uses a fresh base for the next edit', async () => {
  const s = setup()
  const stop = await s.open()
  const late = Promise.withResolvers<Response>()
  s.api.write = () => late.promise
  s.editor.edit('LEFT middle right')
  const saving = s.editor.save()
  await drain()
  s.editor.edit('FIRST middle right')
  s.remote = reply(3, 'LEFT middle RIGHT')
  late.resolve(s.remote)
  await saving
  expect(s.state()).toMatchObject({
    dirty: true,
    draft: 'FIRST middle RIGHT',
    latest: 'LEFT middle RIGHT',
    version: 3,
  })
  s.api.write = async (_, body) => reply(body.version + 1, body.value)
  s.time.advance(700)
  await drain()
  expect(s.calls[1]).toEqual({ version: 3, base: 'opaque-3', value: 'FIRST middle RIGHT' })
  expect(s.state().dirty).toBe(false)
  stop()
})

test('stale preflight keeps both versions, and a confirmation cannot replace a newer version', async () => {
  const s = setup()
  const stop = await s.open()
  s.editor.edit('my words')
  s.remote = reply(2, 'other words')
  await s.editor.save()
  expect(s.calls).toHaveLength(0)
  expect(s.state()).toMatchObject({ draft: 'my words', latest: 'other words', conflict: true })
  s.editor.edit('combined')
  s.time.advance(1000)
  await drain()
  s.remote = reply(3, 'third version')
  await s.editor.resolve(2, 'combined', 'mine')
  expect(s.calls).toHaveLength(0)
  expect(s.state()).toMatchObject({ draft: 'combined', latest: 'third version', conflict: true })
  s.editor.resolve(2, 'combined', 'theirs')
  s.editor.resolve(3, 'earlier', 'theirs')
  expect(s.state().draft).toBe('combined')
  await s.editor.resolve(3, 'combined', 'mine')
  expect(s.calls).toEqual([{ version: 3, value: 'combined' }])
  expect(s.state()).toMatchObject({ dirty: false, conflict: false, version: 4 })
  stop()
})

test('a rejected write refetches, never retries blindly, and requires a deliberate decision', async () => {
  const s = setup()
  const stop = await s.open()
  s.api.write = async () => {
    s.remote = reply(2, 'their update')
    throw new ApiError('Stale record', 409)
  }
  s.editor.edit('my draft')
  await s.editor.save()
  expect(s.readSignals).toHaveLength(3)
  expect(s.state()).toMatchObject({
    draft: 'my draft',
    latest: 'their update',
    conflict: true,
    dirty: true,
  })
  s.time.advance(6000)
  await drain()
  await s.editor.save()
  expect(s.calls).toHaveLength(1)
  s.editor.resolve(2, 'my draft', 'theirs')
  expect(s.state()).toMatchObject({ draft: 'their update', conflict: false, dirty: false })
  stop()
})

test('timeouts keep a draft, then recognize a committed edit even when the save response was lost', async () => {
  const s = setup()
  const stop = await s.open()
  s.editor.edit('pending')
  s.api.write = async () => {
    throw new TypeError('offline')
  }
  await s.editor.save()
  expect(s.state()).toMatchObject({ dirty: true, draft: 'pending' })
  expect(s.state().error).toContain('still in this editor')
  s.remote = reply(2, 'pending')
  await s.editor.save()
  expect(s.calls).toHaveLength(1)
  expect(s.state()).toMatchObject({ dirty: false, draft: 'pending', error: null })
  stop()
})

test('reconnecting retries an offline edit only after a fresh read and merges concurrent changes', async () => {
  for (const lost of ['read', 'write', 'acknowledgement']) {
    const s = setup()
    const stop = await s.open()
    const api = { ...s.api }
    const offline = async () => {
      throw new TypeError('offline')
    }
    if (lost === 'read') s.api.read = offline
    else s.api.write = offline
    s.editor.edit('LEFT middle right')
    s.time.advance(700)
    await drain()
    expect(s.state().dirty).toBe(true)
    s.api.read = offline
    s.time.advance(6000)
    await drain()
    expect(s.calls).toHaveLength(lost === 'read' ? 0 : 1)
    Object.assign(s.api, api)
    if (lost === 'acknowledgement') s.remote = reply(2, 'LEFT middle right')
    else if (lost === 'read') s.remote = reply(2, 'left middle RIGHT')
    // Only a refresh runs on the browser's online event. No further typing.
    await s.editor.refresh()
    s.time.advance(700)
    await drain()
    expect(s.calls).toHaveLength(lost === 'write' ? 2 : 1)
    expect(s.state()).toMatchObject({
      dirty: false,
      conflict: false,
      draft: lost === 'read' ? 'LEFT middle RIGHT' : 'LEFT middle right',
    })
    expect(s.remote.value).toEqual(s.state().draft)
    stop()
    expect(s.time.pending).toBe(0)
  }
})

test('returning online never retries a refusal or overwrites a conflicting edit', async () => {
  for (const mode of ['refused', 'conflict', 'revoked']) {
    const s = setup()
    const stop = await s.open()
    if (mode === 'refused')
      s.api.write = async () => {
        throw new ApiError('invalid', 422)
      }
    else
      s.api.read = async () => {
        throw new TypeError('offline')
      }
    s.editor.edit('my words')
    await s.editor.save()
    s.api.read = async () => {
      if (mode === 'revoked') throw new ApiError('gone', 404)
      return mode === 'conflict' ? reply(2, 'their words') : s.remote
    }
    await s.editor.refresh()
    s.time.advance(6000)
    await drain()
    expect(s.calls).toHaveLength(mode === 'refused' ? 1 : 0)
    expect(s.state()).toMatchObject({
      draft: mode === 'revoked' ? null : 'my words',
      conflict: mode === 'conflict',
      revoked: mode === 'revoked',
    })
    stop()
  }
})

test('hiding the page removes displayed text and stops saves until access has been rechecked', async () => {
  const s = setup()
  const stop = await s.open()
  s.editor.edit('private')
  s.editor.pause()
  expect(s.state()).toMatchObject({ draft: null, latest: null, dirty: true })
  expect(s.time.pending).toBe(0)
  const read = Promise.withResolvers<Response>()
  s.api.read = () => read.promise
  s.editor.resume()
  expect(s.state().draft).toBeNull()
  read.resolve(s.remote)
  await drain()
  expect(s.state().draft).toBe('private')
  s.api.read = async () => {
    throw new ApiError('hidden', 404)
  }
  await s.editor.refresh()
  expect(s.state()).toMatchObject({ draft: null, latest: null, dirty: false, revoked: true })
  s.editor.resume()
  await s.editor.save()
  expect(s.time.pending).toBe(0)
  expect(s.calls).toHaveLength(0)
  stop()
})

test('a missing or non-text projection and a revoked write clear every version of the field', async () => {
  for (const mode of ['missing', 'denied', 'lost during conflict']) {
    const s = setup()
    const stop = await s.open()
    s.editor.edit('local')
    if (mode === 'missing') s.api.read = async () => ({ ...s.remote, value: null })
    else
      s.api.write = async () => {
        if (mode === 'denied') throw new ApiError('denied', 403)
        s.api.read = async () => {
          throw new ApiError('gone', 404)
        }
        throw new ApiError('conflict', 409)
      }
    await s.editor.save()
    expect(s.state()).toMatchObject({ draft: null, latest: null, revoked: true, dirty: false })
    expect(s.time.pending).toBe(0)
    stop()
  }
})

test('ending a session or unmounting aborts in-flight requests and ignores late results', async () => {
  for (const phase of ['read', 'write']) {
    const s = setup()
    const stop = await s.open()
    const result = Promise.withResolvers<Response>()
    if (phase === 'read') s.api.read = () => result.promise
    else s.api.write = () => result.promise
    s.editor.edit('draft')
    const saving = s.editor.save()
    await drain()
    if (phase === 'read') stop()
    else s.session.abort()
    expect((phase === 'read' ? s.readSignals : s.writeSignals).at(-1)?.aborted).toBe(true)
    result.resolve(reply(8, 'late'))
    await saving
    expect(s.changes()).toBe(0)
    expect(s.state().draft).toBeNull()
    expect(s.time.pending).toBe(0)
    if (phase === 'read') expect(s.calls).toHaveLength(0)
    stop()
  }
})

test('a closed editor renders no document data and missing or unsupported fields have no launch action', () => {
  const account = testAccount('writer')
  Object.assign(account.store.getInitialState(), {
    guest: false,
    settings: { ...account.store.getState().settings, workspace_apps: true },
  })
  const record: AppRecord = {
    id: 'a',
    collection: 'docs',
    created_at: 1,
    updated_at: 1,
    version: 2,
    author: '',
    values: { body: 'private' },
  }
  const render = (kind: string, row = record) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <Coedit
          appId={7}
          record={row}
          field={{ name: 'body', type: 'doc', doc: { kind } }}
          onSaved={() => {
            throw new Error('unexpected save')
          }}
        />
      </AccountProvider>
    )
  expect(render('rich')).toContain('Edit live')
  expect(render('text')).not.toContain('private')
  expect(render('text', { ...record, values: {} })).toBe('')
  expect(render('sheet')).toBe('')
})

test('a save interrupted by hiding waits for renewed access, then rebases on the current version', async () => {
  const s = setup()
  const stop = await s.open()
  const fresh = Promise.withResolvers<Response>()
  s.editor.edit('LEFT middle right')
  s.editor.pause()
  s.api.read = () => fresh.promise
  s.editor.resume()
  s.time.advance(3000)
  await drain()
  expect(s.state().draft).toBeNull()
  expect(s.calls).toHaveLength(0)
  fresh.resolve(reply(2, 'left middle RIGHT'))
  await drain()
  s.time.advance(700)
  await drain()
  expect(s.calls).toEqual([{ version: 2, value: 'LEFT middle RIGHT', base: 'opaque-2' }])
  expect(s.state().dirty).toBe(false)
  stop()
})

test('a stale autosave read waits for the next poll and saves against the newer inspector version', async () => {
  const s = setup()
  const stop = await s.open()
  const late = Promise.withResolvers<Response>()
  s.api.read = () => late.promise
  s.editor.edit('LEFT middle right')
  s.time.advance(700)
  s.editor.observe(3)
  late.resolve(reply(2, 'left middle RIGHT'))
  await drain()
  expect(s.calls).toHaveLength(0)
  expect(s.state()).toMatchObject({ draft: 'LEFT middle right', dirty: true })
  s.api.read = async () => reply(3, 'left middle Right')
  s.time.advance(2300)
  await drain()
  expect(s.calls).toHaveLength(0)
  s.time.advance(700)
  await drain()
  expect(s.calls).toEqual([{ version: 3, value: 'LEFT middle Right', base: 'opaque-3' }])
  expect(s.state().dirty).toBe(false)
  stop()
})

test('a hold cancels a pending preflight and later editing replaces the queued save', async () => {
  const s = setup()
  const stop = await s.open()
  s.editor.edit('not yet')
  const pending = s.editor.save()
  s.editor.hold(true)
  await pending
  s.time.advance(800)
  await drain()
  expect(s.calls).toHaveLength(0)
  s.editor.hold(false)
  s.editor.edit('final')
  s.time.advance(700)
  await drain()
  expect(s.calls).toEqual([{ version: 1, value: 'final', base: 'opaque-1' }])
  stop()
})

test('two live editors converge after non-overlapping edits and stop on competing replacements', async () => {
  const one = setup()
  const two = setup()
  let current = reply(1, 'left middle right')
  for (const s of [one, two]) {
    s.api.read = async () => current
    s.api.write = async (_, body) => {
      if (body.version !== current.version) throw new ApiError('changed', 409)
      expect(body.base).toBe(current.base)
      current = reply(current.version + 1, body.value)
      return current
    }
  }
  const stop1 = await one.open()
  const stop2 = await two.open()
  one.editor.edit('LEFT middle right')
  two.editor.edit('left middle RIGHT')
  await one.editor.save()
  await two.editor.save()
  one.time.advance(3000)
  await drain()
  expect(one.state().draft).toBe('LEFT middle RIGHT')
  expect(two.state().draft).toBe(one.state().draft)
  one.editor.edit('LEFT ours RIGHT')
  two.editor.edit('LEFT theirs RIGHT')
  await one.editor.save()
  await two.editor.save()
  expect(current.value).toBe('LEFT ours RIGHT')
  expect(two.state()).toMatchObject({
    conflict: true,
    latest: current.value,
    draft: 'LEFT theirs RIGHT',
  })
  stop1()
  stop2()
})

test('a new revision without a merge base uses strict version checking and cannot reuse an older token', async () => {
  const s = setup()
  const stop = await s.open()
  s.api.read = async () => ({ ...reply(2, 'left middle RIGHT'), base: null })
  s.editor.edit('LEFT middle right')
  await s.editor.save()
  expect(s.calls).toEqual([{ version: 2, value: 'LEFT middle RIGHT' }])
  stop()
})
