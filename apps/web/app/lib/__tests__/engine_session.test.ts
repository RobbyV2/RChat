import { expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { editorSession, UNSAVED, type EditorHost, type ToEditor } from '../engines/session'
import { editorSlots } from '../engines/slots'

const edit = (clock: number, local_only = false) => ({ bytes: Uint8Array.of(clock), local_only })
const update = (clock: number) => ({ op: 'update', ...edit(clock) })

function field(slots = editorSlots()) {
  const clock = new ManualTime()
  const lines: string[] = []
  const end = new AbortController()
  const writes: number[] = []
  const state = {
    readable: true,
    writable: true,
    inView: true,
    pageVisible: true,
    sensitive: false,
    textFocused: false,
  }
  const frames: {
    receive(data: unknown): void
    focus: boolean
    removed: boolean
    input: string
    sent: ToEditor[]
  }[] = []
  const host: EditorHost = {
    field: {},
    slots,
    clock,
    ended: end.signal,
    state: () => state,
    start(receive) {
      const frame = { receive, focus: false, removed: false, input: '', sent: [] as ToEditor[] }
      frames.push(frame)
      return {
        send(packet) {
          frame.sent.push(packet)
        },
        input(next) {
          frame.input = next
        },
        focused: () => frame.focus,
        focus() {
          state.textFocused = false
          frame.focus = true
        },
        focusOutside() {
          frame.focus = false
        },
        remove() {
          frame.removed = true
        },
      }
    },
    line: line => lines.push(line),
    vector: () => Uint8Array.of(writes.length),
    append(bytes) {
      const next = bytes[0]
      if (next !== writes.length) return false
      writes.push(next)
      return true
    },
    history() {
      throw Error()
    },
  }
  const session = editorSession(host)
  session.open()
  const ready = () => frames[frames.length - 1].receive({ op: 'ready' })
  function answer(index: number, updates: ReturnType<typeof edit>[]) {
    const frame = frames[index]
    const flush = frame.sent.find(p => p.op === 'flush')
    if (!flush || flush.op !== 'flush') throw Error()
    frame.receive({ op: 'flushed', answers: flush.id, updates })
  }
  return { slots, frames, clock, state, session, ready, writes, lines, end, answer }
}

test('an opening editor receives intervening remote changes, never an import before ready', () => {
  const { session, frames, ready, state, writes } = field()
  state.textFocused = true
  expect(session.importFile(new Blob(['data']))).toBe(false)
  expect(session.remote(Uint8Array.of(4))).toBe(true)
  ready()
  expect(frames[0].sent).toEqual([{ op: 'update', bytes: Uint8Array.of(4) }])
  expect(session.live).toBe(false)
  expect(session.importFile(new Blob(['data']))).toBe(true)
  const request = frames[0].sent[1]
  if (request.op !== 'import') throw Error()
  frames[0].receive({ ...update(0), answers: request.id })
  frames[0].receive({ ...update(1), answers: request.id })
  expect(writes).toEqual([0])
  expect(frames[0].removed).toBe(true)
  expect(session.counts.invalid).toBe(1)
})

test('a late edit reopens quietly with one ordered flush and excludes subsequent old messages', () => {
  const { session, frames, ready, state, clock, writes, lines, answer } = field()
  state.textFocused = true
  ready()
  expect(session.activate({ x: 8, y: 4 })).toBe(true)
  expect(frames[0].focus).toBe(true)
  frames[0].receive(update(0))
  state.inView = false
  session.changed()
  expect(frames[0].focus).toBe(false)
  clock.advance(1999)
  frames[0].receive(update(1))
  clock.advance(2)
  frames[0].receive(update(2))
  expect(session.state).toBe('draining')
  expect(session.remote(Uint8Array.of(0))).toBe(false)
  expect(frames[0].input).toBe('draining')
  expect(frames).toHaveLength(1)
  frames[0].receive(update(2))
  frames[0].receive({ op: 'flushed', answers: 'wrong', updates: [edit(2)] })
  expect(writes).toEqual([0, 1])
  answer(0, [edit(2), edit(3)])
  answer(0, [edit(4)])
  frames[0].receive({ op: 'undo' })
  expect(writes).toEqual([0, 1, 2, 3])
  expect(lines).toHaveLength(0)
  expect(frames).toHaveLength(2)
  expect(session.counts.flushes).toBe(1)
  expect(session.counts.unused).toBe(1)
})

test('a flush deadline counts visible time, including on a field closed for another', () => {
  const slots = editorSlots(1)
  const first = field(slots)
  first.ready()
  const second = field(slots)
  expect(second.session.state).toBe('waiting')
  expect(first.session.state).toBe('draining')
  expect(slots.occupied).toBe(1)
  first.clock.advance(3000)
  first.state.pageVisible = false
  first.session.changed()
  first.clock.advance(120_000)
  expect(first.lines).toHaveLength(0)
  first.state.pageVisible = true
  first.session.changed()
  first.clock.advance(6999)
  expect(second.frames).toHaveLength(0)
  first.clock.advance(1)
  expect(first.lines).toEqual([UNSAVED])
  expect(first.frames[0].removed).toBe(true)
  expect(second.session.state).toBe('opening')
  expect(first.clock.pending).toBe(0)
  second.session.close()
  expect(slots.occupied).toBe(0)
})

test('a local-only entry, a gap or a focus grab cannot advance the active document', () => {
  for (const cause of ['local', 'gap', 'focus', 'revoke']) {
    const { session, ready, writes, lines, answer, frames, state } = field()
    ready()
    session.close()
    if (cause === 'focus') frames[0].focus = true
    if (cause === 'revoke') state.readable = false
    if (cause === 'local') answer(0, [edit(0), edit(1, true), edit(2)])
    else answer(0, [edit(1), edit(0)])
    expect(writes).toEqual(cause === 'local' ? [0] : [])
    expect(lines).toEqual([UNSAVED])
    expect(session.state).toBe('closed')
  }
})

test('a grab is detected before a message and a revoked field cannot reopen', () => {
  const { session, ready, state, frames, writes, end } = field()
  state.textFocused = true
  ready()
  frames[0].focus = true
  frames[0].receive(update(0))
  expect(writes).toHaveLength(0)
  expect(session.counts.grabbed).toBe(1)
  expect(frames).toHaveLength(2)
  expect(frames[0].removed).toBe(true)
  state.sensitive = true
  ready()
  expect(session.activate()).toBe(false)
  end.abort()
  session.open()
  expect(session.state).toBe('closed')
})

test('read-only sessions, extra fields and opening writes never change a document', () => {
  const { session, state, frames, writes, ready, lines } = field()
  frames[0].receive(update(0))
  state.writable = false
  ready()
  frames[1].receive(update(0))
  ready()
  frames[2].receive({ ...update(0), account: 'another' })
  expect(session.counts.opening).toBe(1)
  expect(session.counts.read_only).toBe(1)
  expect(session.counts.invalid).toBe(1)
  expect(session.state).toBe('closed')
  expect(lines[2]).toBe("This document couldn't be opened here.")
  expect(writes).toHaveLength(0)
})

test('a missing ready message releases the slot after ten visible seconds', () => {
  const { session, frames, state, lines, clock, slots } = field()
  clock.advance(2500)
  state.pageVisible = false
  session.changed()
  clock.advance(20_000)
  expect(session.state).toBe('opening')
  state.pageVisible = true
  session.changed()
  clock.advance(7499)
  expect(slots.occupied).toBe(1)
  clock.advance(1)
  expect(session.state).toBe('closed')
  expect(slots.occupied).toBe(0)
  expect(clock.pending).toBe(0)
  expect(lines).toEqual(['Reload the page to open this document.'])
  frames[0].receive({ op: 'ready' })
  expect(session.live).toBe(false)
  session.open()
  frames[1].receive({ op: 'ready' })
  clock.advance(15_000)
  expect(session.live).toBe(true)
})

test('ending an opening editor removes its deadline and releases the field', () => {
  const { session, lines, clock, slots, end } = field()
  end.abort()
  clock.advance(30_000)
  expect(slots.occupied).toBe(0)
  expect(session.state).toBe('closed')
  expect(lines).toHaveLength(0)
  expect(clock.pending).toBe(0)
})
