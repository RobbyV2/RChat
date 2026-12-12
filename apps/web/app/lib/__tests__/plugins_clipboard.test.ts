import { expect, test } from 'bun:test'
import { flush, ManualTime } from '../clock'
import { clipboardDesk, type ClipboardEntry, type ClipboardQuestion } from '../plugins/clipboard'
import { permissionDesk } from '../plugins/grants'
import type { BrowserClipboard, ClipData } from '../platform/web_plugin_clipboard'
import { samplePlugin } from './helpers/plugin_package'

const text = (s: string, files: File[] = []): ClipData => ({
  sensitive: false,
  formats: new Map([['text/plain', new Blob([s])]]),
  files,
})

async function setup(required: string[], optional: string[] = []) {
  const plugin = await samplePlugin({ permissions: { required, optional } })
  const ended = new AbortController()
  const scope = { kind: 'hosted' as const, ended: ended.signal }
  const clock = new ManualTime()
  const grants = (await permissionDesk({
    scope,
    clock,
    platform: { kind: 'web' },
    present(q) {
      q.accept(required.map(p => plugin.id + '/' + p))
    },
  })(plugin, []))!
  const prompts: ClipboardQuestion[] = []
  const writes: string[][] = []
  let focused = true
  let clipboard: ClipData = text('one')
  let deliver: ((data: ClipData) => void) | undefined
  let includeFiles = false
  let reads = 0
  const device: BrowserClipboard = {
    focused: () => focused,
    read: async () => {
      reads++
      return clipboard
    },
    write: async parts => {
      writes.push([...parts.keys()])
      return true
    },
    pastes: (files, post) => {
      includeFiles = files
      deliver = post
      return () => {
        deliver = undefined
      }
    },
  }
  const desk = clipboardDesk({
    clock,
    present(q) {
      prompts.push(q)
      q.accept([])
    },
  })
  const connect = () => desk.connect(scope, grants, plugin, device)
  const gesture = () => grants.gesture(plugin, 'paste')!.token
  return {
    connect,
    device,
    desk,
    prompts,
    plugin,
    grants,
    scope,
    clock,
    gesture,
    writes,
    paste: (item: ClipData) => deliver?.(item),
    set: (next: ClipData) => {
      clipboard = next
    },
    focus: (on: boolean) => {
      focused = on
    },
    reads: () => reads,
    files: () => includeFiles,
    stop: () => ended.abort(),
  }
}

test('a write grant produces no read path and a stale writer cannot run', async () => {
  const empty = await setup([])
  expect(empty.connect()).toBeNull()
  empty.stop()
  const f = await setup(['clipboard:write'])
  const { api } = f.connect()!
  expect('read' in api || 'watch' in api || 'format' in api).toBe(false)
  expect(f.connect()).toBeNull()
  expect(f.desk.connect({ ...f.scope }, f.grants, f.plugin, f.device)).toBeNull()
  expect(f.desk.connect(f.scope, f.grants, { ...f.plugin }, f.device)).toBeNull()
  const replace = api.write!
  expect(await replace({ 'text/plain': new Uint8Array([97]) })).toBe(true)
  expect(await replace({ 'text/danger': new Uint8Array() })).toBe(false)
  f.focus(false)
  expect(await api.clear!()).toBe(false)
  f.focus(true)
  expect(await api.clear!()).toBe(true)
  f.stop()
  expect(await replace({ 'text/plain': new Uint8Array() })).toBe(false)
  expect(f.writes).toEqual([['text/plain'], ['text/plain']])
  expect(f.reads()).toBe(0)
})

test('a clipboard read consumes one matching gesture, redacts secrets and expires prior formats', async () => {
  const f = await setup(['clipboard:read', 'signals'])
  const { api } = f.connect()!
  expect('watch' in api || 'write' in api).toBe(false)
  const token = f.gesture()
  expect(await api.read!('other', token)).toBeNull()
  const entry = (await api.read!('paste', token))!
  expect(entry.sensitive || entry.text).toBe('one')
  expect(await api.read!('paste', token)).toBeNull()
  expect(f.reads()).toBe(1)
  expect(new TextDecoder().decode((await api.format!(entry.seq, 'text/plain'))!)).toBe('one')
  f.set({ sensitive: true })
  const next = await api.read!('paste', f.gesture())
  expect(next).toEqual({ sensitive: true, seq: entry.seq + 1, at: f.clock.now() })
  expect(await api.format!(entry.seq, 'text/plain')).toBeNull()
  expect(f.prompts.length).toBe(1)
  expect(f.prompts[0].egress).toBe(true)
  f.stop()
})

test('a slow listener gets the latest paste and a missed count, and pause releases file handles', async () => {
  const f = await setup(['clipboard:watch', 'clipboard:files'])
  const { api } = f.connect()!
  let resume!: () => void
  const wait = new Promise<void>(resolve => {
    resume = resolve
  })
  const received: [ClipboardEntry, number][] = []
  const off = await api.watch!(async (entry, missed) => {
    received.push([entry, missed])
    await wait
  })
  expect(f.files()).toBe(true)
  expect(f.prompts.map(q => q.access)).toEqual(['watch', 'files'])
  expect(f.desk.snapshot().watching.length).toBe(1)
  f.paste(text('one'))
  await flush()
  f.paste(text('two'))
  f.paste(text('three', [new File(['word'], 'note.txt')]))
  resume()
  await flush()
  expect(received.length).toBe(2)
  const [latest, missed] = received[1]
  expect(missed).toBe(1)
  if (latest.sensitive) throw new Error('Expected a visible entry')
  expect(latest.text).toBe('three')
  const file = latest.files![0]
  expect('path' in file).toBe(false)
  expect(await file.read(-1)).toBeNull()
  expect(await file.read(0, 9 * 1024 * 1024)).toBeNull()
  expect(await file.read(2, 1)).toEqual(new Uint8Array([114]))
  f.desk.pause(true, f.plugin)
  expect(f.desk.snapshot().watching.length).toBe(0)
  expect(await file.read()).toBeNull()
  expect(f.connect()).toBeNull()
  f.desk.pause(false, f.plugin)
  expect(await api.watch!(async () => {})).toBeNull()
  expect(f.connect()?.api.watch).not.toBeUndefined()
  off?.()
  f.stop()
})

test('an in-flight read returns nothing after global pause or a permission change', async () => {
  for (const pause of [true, false]) {
    const f = await setup(['clipboard:read'], ['signals'])
    let send!: (data: ClipData) => void
    f.device.read = () =>
      new Promise(resolve => {
        send = resolve
      })
    const { api } = f.connect()!
    const reading = api.read!('paste', f.gesture())
    await flush()
    if (pause) f.desk.pause(true)
    else expect(await f.grants.request(f.plugin, 'paste', f.gesture(), ['signals'])).toBe(true)
    send(text('late'))
    expect(await reading).toBeNull()
    if (pause) expect(f.connect()).toBeNull()
    f.stop()
  }
})

test('one pasted file needs no ongoing watch and the next request expires', async () => {
  const f = await setup(['clipboard:read', 'clipboard:files'])
  delete f.device.read
  const { api } = f.connect()!
  expect('watch' in api).toBe(false)
  const upcoming = api.read!('paste', f.gesture())
  await flush()
  f.paste(text('photo', [new File(['image'], 'a.png')]))
  const item = await upcoming
  if (!item || item.sensitive) throw new Error('No pasted file')
  expect(item.files?.[0].name).toBe('a.png')
  expect(f.clock.pending).toBe(0)
  expect(f.desk.snapshot().watching.length).toBe(0)
  const expired = api.read!('paste', f.gesture())
  await flush()
  f.clock.advance(5000)
  expect(await expired).toBeNull()
  expect(f.clock.pending).toBe(0)
  f.stop()
})
