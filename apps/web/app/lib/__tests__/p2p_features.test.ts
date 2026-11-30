import { beforeAll, describe, expect, test } from 'bun:test'
import { AclWorld, devOwner } from './p2p_acl_world'
import { AGREED } from '../p2p/limits'
import { CHANNELS, KICK, SERVER } from '../p2p/acl/rules'
import { trimContent, type Carried } from '../p2p/acl_room'
import { ContentView } from '../p2p/acl/visibility'
import { CARRY_REGISTERS } from '../p2p/server/transfer'
import {
  mergedSwitches,
  resolvedChoices,
  switchMap,
  switchPages,
  switchesContent,
} from '../features/register'
import { offPart, partsOf, roomSwitches } from '../features/parts'
import { loadPerms } from './helpers/perms'

beforeAll(() => loadPerms())

const world = () => {
  const w = new AclWorld({ model: false, agreed: AGREED })
  w.genesis('O1', ['O'])
  w.channel('O1')
  return w
}
const role = (w: AclWorld, pos: number, bits: number) => w.ok('O1', 'role_create', { pos, bits }).id
const join = (w: AclWorld, dev: string) => {
  w.ok('O1', 'add', { to: devOwner(dev) })
  return w.ok(dev, 'join')
}
const choices = (w: AclWorld) => resolvedChoices(w.state().facts.features ?? null)
const FILE = { h: 'x', size: 1, n: 1, name: 'a.txt' }

describe('features: a room keeps its feature choices in a register', () => {
  test('admitted by the generic rule; owners and Manage server holders write it', () => {
    const w = world()
    const MGR = role(w, 5, SERVER)
    const MOD = role(w, 4, KICK)
    for (const d of ['A1', 'B1']) join(w, d)
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    w.ok('O1', 'assign', { to: 'B', role: MOD })
    expect(choices(w)).toBeNull()
    const rows: [string, string, Record<string, unknown>, Record<string, boolean> | null][] = [
      ['the owner', 'O1', { sw: { attachments: false } }, { attachments: false }],
      [
        'Manage server',
        'A1',
        { sw: { attachments: true, calls: false } },
        { attachments: true, calls: false },
      ],
      [
        'a moderator without it',
        'B1',
        { sw: { calls: true } },
        { attachments: true, calls: false },
      ],
      [
        'a malformed write is not read',
        'A1',
        { sw: { attachments: 'no' } },
        { attachments: true, calls: false },
      ],
      [
        'keys this app does not know are kept',
        'A1',
        { sw: { attachments: true, later_thing: false } },
        { attachments: true, later_thing: false },
      ],
    ]
    for (const [what, dev, c, want] of rows) {
      expect([what, w.act(dev, 'features', c).v.s]).toEqual([what, 'A'])
      expect([what, choices(w)]).toEqual([what, want])
    }
  })

  test('concurrent latest writes read with off winning per key', () => {
    expect(
      mergedSwitches({ sw: { attachments: true, calls: true } }, [
        { sw: { attachments: true, calls: true } },
        { sw: { calls: false, future_key: true } },
      ])
    ).toEqual({ sw: { attachments: true, calls: false, future_key: true } })
  })

  test('two full registers retain effective switches and stay readable', () => {
    const fill = (prefix: string) => ({
      sw: Object.fromEntries(Array.from({ length: 127 }, (_, i) => [prefix + i, false])),
    })
    const a = fill('a')
    const b = fill('b')
    a.sw.attachments = true
    b.sw.attachments = false
    const result = resolvedChoices(mergedSwitches(a, [a, b]))
    expect(result).toEqual(resolvedChoices(mergedSwitches(b, [b, a])))
    expect(result?.attachments).toBe(false)
    expect(Object.keys(result ?? {})).toHaveLength(255)
    const change = switchesContent({ sw: result }, { attachments: true })
    expect(switchMap(change)).toEqual({ attachments: true })
    const w = world()
    const manager = role(w, 4, SERVER)
    join(w, 'A1')
    const common = w.ok('O1', 'assign', { to: 'A', role: manager })
    w.ok('O1', 'features', a, { ap: [common.id] })
    w.ok('A1', 'features', b, { ap: [common.id] })
    expect(choices(w)).toEqual(result)
    w.ok('O1', 'features', change)
    expect(choices(w)).toEqual({ ...result, attachments: true })
    const after = w.ok('O1', 'features', switchesContent({ sw: choices(w) }, { calls: false }))
    w.ok('A1', 'features', { sw_delta: true, sw: { attachments: false } }, { ap: [after.id] })
    w.ok(
      'O1',
      'features',
      { sw_delta: true, sw: { attachments: true, calls: true } },
      { ap: [after.id] }
    )
    expect(choices(w)).toEqual({ ...result, attachments: false, calls: true })
    const copy = world()
    const pages = switchPages({ sw: choices(w) })
    for (const page of pages) {
      expect(switchMap(page)).not.toBeNull()
      copy.ok('O1', 'features', page)
    }
    expect(choices(copy)).toEqual(choices(w))
  })

  test('a write keeps every choice it does not change', () => {
    expect(
      switchesContent({ sw: { calls: false, later_thing: true }, x: 1 }, { attachments: false })
    ).toEqual({
      sw: { calls: false, later_thing: true, attachments: false },
      x: 1,
    })
    expect(
      switchMap({ sw: Object.fromEntries(Array.from({ length: 129 }, (_, i) => [`k${i}`, true])) })
    ).toBeNull()
    expect(switchMap({ sw: { 'Not a key': true } })).toBeNull()
  })

  test('files sent after the room turned them off are hidden, earlier ones stay', () => {
    const w = world()
    join(w, 'A1')
    const before = w.content('A1', 'msg', { body: 'early', att: [FILE] })
    w.ok('O1', 'features', { sw: { attachments: false } })
    const after = w.content('A1', 'msg', { body: 'late', att: [FILE] })
    const text = w.content('A1', 'msg', { body: 'text' })
    const view = w.view()
    expect(view.hidden(before)).toBeNull()
    expect(view.hidden(after)).toEqual({ why: 'off', key: 'attachments' })
    expect(view.hidden(text)).toBeNull()
  })

  test('thread replies follow the channel decision at the time they were sent', () => {
    const w = world()
    w.channel('O1', 'c1')
    const root = w.content('O1', 'msg', { ch: 'c0', body: 'Topic' })
    const inThread = { ch: 'c0', thread: root.id, body: 'Reply' }
    const earlier = w.content('O1', 'msg', inThread)
    w.ok('O1', 'chfeatures', { ch: 'c0', sw: { threads: false } })
    const stopped = w.content('O1', 'msg', inThread)
    const top = w.content('O1', 'msg', { ch: 'c0', body: 'New topic' })
    const open = w.content('O1', 'msg', { ch: 'c1', thread: 'another-root', body: 'Reply' })
    const frames = [root, earlier, stopped, top, open].map(trimContent).map(trimContent)
    const view = new ContentView(w.ref.acl, frames)
    expect(frames.map(msg => view.hidden(msg))).toEqual([
      null,
      null,
      { why: 'off', key: 'threads' },
      null,
      null,
    ])
    expect(offPart('msg', inThread, roomSwitches({}, { threads: false }, {}))?.key).toBe('threads')
  })

  test('replies and forwarded copies follow the channel at their signed time', () => {
    const w = world()
    const root = w.content('O1', 'msg', { ch: 'c0', body: 'topic' })
    const quoted = { ch: 'c0', reply: root.id, body: 'answer' }
    const copied = { ch: 'c0', fwd: { name: 'Other', ts: 1, body: 'copy' } }
    const originals = [quoted, copied].map(row => w.content('O1', 'msg', row))
    w.ok('O1', 'chfeatures', { ch: 'c0', sw: { replies: false, forwarding: false } })
    const stopped = [quoted, copied].map(row => w.content('O1', 'msg', row))
    const plain = w.content('O1', 'msg', { ch: 'c0', body: 'another' })
    const frames = [root, ...originals, ...stopped, plain].map(trimContent).map(trimContent)
    const view = new ContentView(w.ref.acl, frames)
    expect(frames.map(row => view.hidden(row))).toEqual([
      null,
      null,
      null,
      { why: 'off', key: 'replies' },
      { why: 'off', key: 'forwarding' },
      null,
    ])
  })

  test('a closed everyone switch silences the ping at its signed time and keeps the message', () => {
    const w = world()
    const body = { ch: 'c0', body: '@everyone: lunch', everyone: true }
    const first = w.content('O1', 'msg', body)
    w.ok('O1', 'chfeatures', { ch: 'c0', sw: { mention_everyone: false } })
    const quiet = w.content('O1', 'msg', body)
    w.ok('O1', 'chfeatures', { ch: 'c0', sw: { mention_everyone: true } })
    const last = w.content('O1', 'msg', body)
    const frames = [first, quiet, last].map(trimContent).map(trimContent)
    const view = new ContentView(w.ref.acl, frames)
    expect(frames.map(row => view.hidden(row))).toEqual([null, null, null])
    expect(frames.map(row => view.mentionsEveryone(row))).toEqual([true, false, true])
  })

  test('signed edits keep permitted text and independently apply descriptions', () => {
    const w = world()
    const topic = w.content('O1', 'msg', { ch: 'c0', body: 'First' })
    const patch = (body: string, extra: Record<string, unknown> = {}) =>
      w.content('O1', 'edit', { ch: 'c0', target: topic.id, body, ...extra })
    const allowed = patch('Second')
    w.ok('O1', 'chfeatures', { ch: 'c0', sw: { edits: false } })
    const mixed = patch('Hidden', { alts: { picture: 'Sleeping cat' } })
    const denied = patch('Hidden too')
    const hidden = patch('Preview snapshot', { noemb: true })
    w.ok('O1', 'chfeatures', { ch: 'c0', sw: { edits: true } })
    const input = [topic, allowed, mixed, denied, hidden]
    for (const frames of [input, input.map(trimContent).map(trimContent)]) {
      const view = new ContentView(w.ref.acl, frames)
      expect(view.editsOf(frames[0]).body?.id).toBe(allowed.id)
      expect(view.editsOf(frames[0]).alts?.id).toBe(mixed.id)
      expect(view.previewChoice(frames[0])?.hidden).toBe(true)
    }
    const resumed = patch('Third')
    expect(w.view().editsOf(topic).body?.id).toBe(resumed.id)
    expect(w.view().editsOf(topic).alts?.id).toBe(mixed.id)
  })

  test('only additions are gated when a room stops reactions and pins', () => {
    const w = world()
    const root = w.content('O1', 'msg', { ch: 'c0', body: 'Topic' })
    const mark = (t: 'react' | 'pin', on: boolean) =>
      w.content('O1', t, { ch: 'c0', target: root.id, key: '✅', on })
    const before = [mark('react', true), mark('pin', true)]
    w.ok('O1', 'chfeatures', { ch: 'c0', sw: { reactions: false, pins: false } })
    const additions = [mark('react', true), mark('pin', true)]
    const removals = [mark('react', false), mark('pin', false)]
    const frames = [root, ...before, ...additions, ...removals].map(trimContent).map(trimContent)
    const view = new ContentView(w.ref.acl, frames)
    expect(frames.map(row => view.hidden(row))).toEqual([
      null,
      null,
      null,
      { why: 'off', key: 'reactions' },
      { why: 'off', key: 'pins' },
      null,
      null,
    ])
    expect(view.pinned(frames[0])).toBe(false)
    expect(view.reactions(frames[0])).toEqual([])
  })

  test('an own send with files is refused while they are off', () => {
    expect(partsOf('msg', { att: [FILE] })).toEqual(['att'])
    expect(partsOf('msg', { fwd: { att: [FILE] } })).toEqual(['fwd', 'att'])
    expect(partsOf('msg', { att: [] })).toEqual([])
    expect(offPart('msg', { att: [FILE] }, roomSwitches({ attachments: false }))).toEqual({
      on: false,
      key: 'attachments',
      at: 'server',
      why: 'switch',
    })
    expect(offPart('msg', { att: [FILE] }, roomSwitches({}))).toBeNull()
  })

  test('compact content keeps file presence across a room restart', () => {
    const w = world()
    const before = w.content('O1', 'msg', { ch: 'c0', att: [FILE] })
    w.ok('O1', 'features', { sw: { attachments: false } })
    const file = w.content('O1', 'msg', { ch: 'c0', att: [FILE] })
    const forward = w.content('O1', 'msg', { ch: 'c0', fwd: { att: [FILE] } })
    const plain = w.content('O1', 'msg', { ch: 'c0', body: 'hello' })
    const packed = [before, file, forward, plain].map(trimContent).map(trimContent)
    const visible = new ContentView(w.ref.acl, packed)
    expect(visible.visible(packed[0])).toBe(true)
    for (const post of packed.slice(1, 3)) {
      expect(post.c).toEqual({ ch: 'c0' })
      expect(visible.hidden(post)).toEqual({ why: 'off', key: 'attachments' })
    }
    expect(visible.visible(packed[3])).toBe(true)
  })

  test('an upgrade carries the choices', () => {
    const entry = CARRY_REGISTERS.find(r => r.type === 'features')!
    const s = { features: { sw: { calls: false } } } as unknown as Carried
    expect(entry.step('')).not.toBe(CARRY_REGISTERS.find(r => r.type === 'colors')!.step(''))
    expect(entry.keys(s)).toEqual([''])
    expect(entry.content(s, '', {})).toEqual({ sw: { calls: false } })
    expect(entry.keys({} as unknown as Carried)).toEqual([])
  })
})

describe('channel feature choices', () => {
  test('channel managers choose features for their channel', () => {
    const w = world()
    const manager = role(w, 4, CHANNELS)
    for (const dev of ['A1', 'B1']) join(w, dev)
    w.ok('O1', 'assign', { to: 'A', role: manager })
    w.channel('O1', 'c1')
    const value = (ch: string) => resolvedChoices(w.state().facts.channelFeatures.get(ch) ?? null)
    w.act('B1', 'chfeatures', { ch: 'c0', sw: { attachments: false } })
    expect(value('c0')).toBeNull()
    const before = w.content('O1', 'msg', { ch: 'c0', att: [FILE] })
    w.ok('A1', 'chfeatures', {
      ch: 'c0',
      sw: { attachments: false, custom_embeds: false, future_key: true },
    })
    const after = w.content('O1', 'msg', { ch: 'c0', att: [FILE] })
    const card = w.content('O1', 'msg', { ch: 'c0', emb: [{ title: 'Meeting' }] })
    const other = w.content('O1', 'msg', { ch: 'c1', att: [FILE] })
    expect(value('c0')).toEqual({ attachments: false, custom_embeds: false, future_key: true })
    expect(value('c1')).toBeNull()
    expect(w.view().visible(before)).toBe(true)
    expect(w.view().hidden(after)).toEqual({ why: 'off', key: 'attachments' })
    expect(w.view().hidden(card)).toEqual({ why: 'off', key: 'custom_embeds' })
    expect(w.view().visible(other)).toBe(true)
    w.act('A1', 'chfeatures', { ch: 'c0', sw: { attachments: 'off' } })
    expect(value('c0')?.attachments).toBe(false)
  })

  test('channel snapshots carry a distinct choice per channel', () => {
    const entry = CARRY_REGISTERS.find(r => r.type === 'chfeatures')!
    const raw = { ch: 'c0', sw: { attachments: false, unseen: true } }
    const s = {
      channels: { c0: {}, c1: {} },
      channelFeatures: { c0: raw, gone: {} },
    } as unknown as Carried
    expect(entry.keys(s)).toEqual(['c0'])
    expect(entry.step('c0')).not.toBe(entry.step('c1'))
    expect(entry.content(s, 'c0', {})).toEqual(raw)
  })
})
