import type { Cancel, Time } from '../clock'
import { randomHex } from '../bytes'
import { arr, bool, bytes, exactObject, obj, str, tagged, type Infer } from '../schema'
import type { EditorSlot, EditorSlots } from './slots'

const MIB = 1024 * 1024
const update = bytes({ max: MIB }).refine(
  data =>
    data.byteLength > 0 &&
    data.buffer instanceof ArrayBuffer &&
    data.byteLength === data.buffer.byteLength,
  'an unshared document update'
)
const requestId = str({ min: 1, max: 64 })
const edit = obj({ bytes: update, local_only: bool })
const message = exactObject(
  tagged('op', {
    ready: obj({}),
    update: edit.extend({ answers: requestId.optional() }),
    flushed: obj({
      answers: requestId,
      updates: arr(exactObject(edit), { max: 4096 }).refine(
        entries => entries.reduce((n, e) => n + e.bytes.byteLength, 0) <= 16 * MIB,
        'an ordered batch within the document limit'
      ),
    }),
    undo: obj({}),
    redo: obj({}),
  })
)

export const UNSAVED = "Some of your typing wasn't saved."
const CLOSED = "This document couldn't be opened here."
const GRACE = 2000
const WAIT = 10_000
type Reason = 'opening' | 'local_only' | 'unused' | 'gap' | 'grabbed' | 'invalid' | 'read_only'
type Packet = Infer<typeof message>
type Point = { x: number; y: number }

export type ToEditor =
  | { op: 'focus'; point?: Point }
  | { op: 'import'; id: string; file: Blob }
  | { op: 'flush'; id: string; vector: Uint8Array }
  | { op: 'read_only'; value: boolean }
  | { op: 'update'; bytes: Uint8Array }

export interface EditorFrame {
  // This is a fresh, isolated frame with one private port. No application object
  // is posted to it. The host sends only the narrowed operations above.
  send(packet: ToEditor): void
  input(state: 'opening' | 'live' | 'inert' | 'draining'): void
  focused(): boolean
  focus(): void
  focusOutside(): void
  remove(): void
}

export interface EditorHost {
  readonly clock: Time
  readonly slots: EditorSlots
  readonly field: object
  readonly ended: AbortSignal
  // Re-read from host state at every transition and on each incoming message.
  state(): {
    readable: boolean
    writable: boolean
    pageVisible: boolean
    inView: boolean
    sensitive: boolean
    textFocused: boolean
  }
  start(receive: (data: unknown) => void): EditorFrame
  line(line: string): void
  vector(): Uint8Array
  // Commits atomically with the member's undo origin only if this edit can
  // integrate with no pending inserts or deletions at the current revision.
  append(bytes: Uint8Array): boolean
  history(direction: 'undo' | 'redo'): void
}

interface Waiting {
  remaining: number
  since: number | null
}
interface Opening extends Waiting {
  kind: 'opening'
  remote: Uint8Array[]
  bytes: number
}
interface Ready {
  kind: 'ready'
  live: boolean
  stopped: number
  request?: string
}
interface Draining extends Waiting {
  kind: 'draining'
  id: string
  moved: boolean
}
interface Generation {
  phase: Opening | Ready | Draining | { kind: 'removed' }
  view: EditorFrame
  slot: EditorSlot
  cancel: Cancel
  writable: boolean
  couldHaveTyped: boolean
}

export function editorSession(host: EditorHost) {
  const { clock, ended } = host
  const counts = {
    applied: 0,
    opening: 0,
    local_only: 0,
    unused: 0,
    gap: 0,
    grabbed: 0,
    invalid: 0,
    read_only: 0,
    ignored: 0,
    flushes: 0,
    lost: 0,
  }
  let frame: Generation | null = null
  let wanted = false
  let pending: Cancel | null = null
  let poll: Cancel | null = null
  let retriedOpening = false
  let blocked = false
  const failures: number[] = []

  function lost() {
    counts.lost++
    host.line(UNSAVED)
  }

  function remove(g: Generation) {
    if (g.phase.kind === 'removed') return
    g.phase = { kind: 'removed' }
    g.cancel()
    if (frame === g) {
      frame = null
      poll?.()
      poll = null
    }
    try {
      g.view.remove()
    } finally {
      g.slot.release()
    }
    enqueue()
  }

  function abandon(g: Generation) {
    if (g.phase.kind === 'removed') return
    const warn = g.couldHaveTyped
    remove(g)
    if (warn) lost()
  }

  function send(g: Generation, packet: ToEditor) {
    if (frame !== g || ended.aborted || !host.state().readable) return false
    const phase = g.phase
    try {
      g.view.send(packet)
      return frame === g && g.phase === phase
    } catch {
      wanted = false
      abandon(g)
      if (!g.couldHaveTyped) host.line(CLOSED)
      return false
    }
  }

  // A background tab can be suspended without its frame making progress.
  // Both waits use the same visible-time budget and release the occupied slot.
  function deadline(g: Generation, visible: boolean) {
    const p = g.phase
    if (p.kind !== 'draining' && p.kind !== 'opening') return
    const expired = () => {
      if (frame !== g || g.phase !== p) return
      if (p.kind === 'draining') return abandon(g)
      wanted = false
      remove(g)
      host.line('Reload the page to open this document.')
    }
    const now = clock.elapsed()
    if (p.since !== null) {
      p.remaining -= Math.max(0, now - p.since)
      p.since = visible ? now : null
      if (p.remaining <= 0) return expired()
      if (visible) return
      g.cancel()
    } else if (visible) {
      p.since = now
      g.cancel = clock.after(p.remaining, expired)
    }
  }

  function retire(g: Generation, immediate = false) {
    if (g.phase.kind === 'removed' || g.phase.kind === 'draining') return
    const phase: Draining = {
      kind: 'draining',
      id: randomHex(16),
      remaining: WAIT,
      since: null,
      moved: false,
    }
    g.cancel()
    g.phase = phase
    g.slot.draining()
    g.view.input('draining')
    if (g.view.focused()) g.view.focusOutside()
    if (frame !== g || g.phase !== phase) return
    phase.moved = !g.view.focused()
    const state = host.state()
    if (!g.couldHaveTyped) return remove(g)
    if (immediate || !state.readable || !state.writable || ended.aborted) return abandon(g)
    counts.flushes++
    deadline(g, state.pageVisible)
    try {
      send(g, { op: 'flush', id: phase.id, vector: host.vector().slice() })
    } catch {
      abandon(g)
    }
  }

  function refuse(g: Generation, why: Reason) {
    counts[why]++
    const quiet =
      (why === 'unused' && g.couldHaveTyped) ||
      (why === 'grabbed' && g.phase.kind === 'opening' && !retriedOpening)
    if (quiet && why === 'grabbed') retriedOpening = true
    if (!quiet) {
      const now = clock.elapsed()
      while (failures.length && now - failures[0] >= 60_000) failures.shift()
      failures.push(now)
      if (failures.length >= 3) {
        wanted = false
        blocked = true
      }
      host.line(wanted ? 'This document was reopened.' : CLOSED)
    }
    retire(g, why === 'grabbed' || why === 'read_only')
  }

  // The guard precedes parsing, even for a retired frame's last answer.
  function refresh(g: Generation): boolean {
    const phase = g.phase
    if (frame !== g || phase.kind === 'removed') return false
    const state = host.state()
    if (!state.readable || ended.aborted) {
      wanted = false
      if (phase.kind === 'draining') abandon(g)
      else retire(g, true)
      return false
    }
    if (phase.kind === 'draining') {
      if (!state.writable) {
        abandon(g)
        return false
      }
      if (g.view.focused()) {
        if (phase.moved) {
          counts.grabbed++
          g.view.focusOutside()
          abandon(g)
          return false
        }
        phase.moved = true
        g.view.focusOutside()
        return false
      }
      phase.moved = true
      deadline(g, state.pageVisible)
      return frame === g
    }
    if (g.view.focused() && state.textFocused) {
      refuse(g, 'grabbed')
      return false
    }
    if (phase.kind === 'opening') {
      deadline(g, state.pageVisible)
      return frame === g && g.phase === phase
    }
    if (state.writable !== g.writable) {
      g.writable = state.writable
      phase.request = undefined
      if (!send(g, { op: 'read_only', value: !g.writable })) return false
      if (!g.writable && g.couldHaveTyped) {
        retire(g, true)
        return false
      }
    }
    const live = state.pageVisible && state.inView && !state.sensitive && !state.textFocused
    if (live !== phase.live) {
      if (phase.live) phase.stopped = clock.elapsed()
      phase.live = live
      g.view.input(live ? 'live' : 'inert')
    }
    if (live && g.writable) g.couldHaveTyped = true
    if (g.view.focused()) {
      if (live) g.slot.used()
      else g.view.focusOutside()
    }
    return frame === g && g.phase === phase
  }

  function apply(data: Uint8Array) {
    try {
      if (host.append(data.slice())) {
        counts.applied++
        return true
      }
    } catch {
      // Malformed updates cannot be skipped over in an ordered session.
    }
    return false
  }

  function drain(g: Generation, p: Draining, packet: Packet) {
    if (packet.op !== 'flushed' || packet.answers !== p.id) return
    g.cancel()
    // Retire the port before calling member code. Even a reentrant delivery
    // cannot use the same answer twice.
    p.id = ''
    for (const [i, entry] of packet.updates.entries()) {
      if (entry.local_only) {
        counts.local_only++
        if (i + 1 < packet.updates.length) lost()
        break
      }
      const state = host.state()
      if (
        frame !== g ||
        ended.aborted ||
        !state.readable ||
        !state.writable ||
        g.view.focused() ||
        !apply(entry.bytes)
      ) {
        counts.gap++
        lost()
        break
      }
    }
    remove(g)
  }

  function receive(g: Generation, data: unknown) {
    if (!refresh(g)) return
    const parsed = message.parse(data)
    const phase = g.phase
    if (!parsed.ok) {
      if (parsed.unknown || phase.kind === 'draining') counts.ignored++
      else refuse(g, 'invalid')
      return
    }
    const packet = parsed.value
    if (phase.kind === 'draining') return drain(g, phase, packet)
    if (packet.op === 'ready' && phase.kind === 'opening') {
      g.cancel()
      const ready: Ready = { kind: 'ready', live: false, stopped: -Infinity }
      g.phase = ready
      g.view.input('inert')
      for (const bytes of phase.remote) {
        if (g.phase !== ready || !send(g, { op: 'update', bytes })) return
      }
      refresh(g)
      return
    }
    if (phase.kind !== 'ready') return refuse(g, 'opening')
    if (packet.op === 'undo' || packet.op === 'redo') {
      if (phase.live && g.writable) host.history(packet.op)
      return
    }
    if (packet.op !== 'update') {
      counts.ignored++
      return
    }
    if (!g.writable) return refuse(g, 'read_only')
    if (packet.local_only) return refuse(g, 'local_only')
    if (packet.answers !== undefined) {
      if (packet.answers !== phase.request) return refuse(g, 'invalid')
      phase.request = undefined
    } else if (!phase.live && clock.elapsed() - phase.stopped > GRACE) {
      return refuse(g, 'unused')
    }
    if (!apply(packet.bytes)) return refuse(g, 'gap')
  }

  function close() {
    wanted = false
    pending?.()
    pending = null
    if (frame) retire(frame)
  }

  function enqueue() {
    if (frame || pending || !wanted || ended.aborted || !host.state().readable) return
    let started = false
    const cancel = host.slots.enter(host.field, {
      evict: close,
      start(slot) {
        started = true
        pending = null
        if (!wanted || ended.aborted || !host.state().readable) return slot.release()
        let generation: Generation | undefined
        try {
          const view = host.start(data => {
            if (generation && frame === generation) receive(generation, data)
          })
          generation = {
            view,
            slot,
            couldHaveTyped: false,
            writable: host.state().writable,
            phase: { kind: 'opening', remote: [], bytes: 0, remaining: WAIT, since: null },
            cancel: () => {},
          }
          frame = generation
          view.input('opening')
          if (frame !== generation || !refresh(generation)) return
          poll = clock.every(50, changed)
        } catch {
          wanted = false
          if (generation) remove(generation)
          else slot.release()
          host.line(CLOSED)
        }
      },
    })
    if (!started) pending = cancel
  }

  function changed() {
    if (frame) refresh(frame)
    else if (!host.state().readable || ended.aborted) close()
  }
  ended.addEventListener('abort', changed, { once: true })

  return {
    get counts() {
      return { ...counts }
    },
    get state() {
      return frame?.phase.kind ?? (pending ? 'waiting' : 'closed')
    },
    get live() {
      return frame?.phase.kind === 'ready' && frame.phase.live
    },
    // Called by the host on view, account, permission, text focus, sensitive
    // dialog and page visibility changes, including while a flush is pending.
    changed,
    open() {
      if (blocked || ended.aborted || !host.state().readable) return
      wanted = true
      enqueue()
    },
    close,
    replace() {
      if (frame) retire(frame)
    },
    activate(point?: Point) {
      const g = frame
      if (!g || g.phase.kind !== 'ready' || !refresh(g)) return false
      const phase = g.phase
      const state = host.state()
      if (!state.pageVisible || !state.inView || state.sensitive) return false
      if (point && (!Number.isFinite(point.x) || !Number.isFinite(point.y))) return false
      g.slot.used()
      g.view.input('live')
      if (frame !== g || g.phase !== phase || ended.aborted) return false
      g.view.focus()
      if (!refresh(g) || g.phase !== phase) return false
      if (!phase.live) {
        g.view.input('inert')
        return false
      }
      return send(g, point ? { op: 'focus', point: { x: point.x, y: point.y } } : { op: 'focus' })
    },
    importFile(file: Blob) {
      const g = frame
      if (
        !g ||
        !refresh(g) ||
        g.phase.kind !== 'ready' ||
        !g.writable ||
        g.phase.request ||
        file.size > 48 * MIB
      )
        return false
      const id = randomHex(16)
      g.phase.request = id
      return send(g, { op: 'import', id, file: file.slice(0, file.size, file.type) })
    },
    remote(bytes: Uint8Array) {
      const g = frame
      if (!g || !refresh(g)) return false
      if (g.phase.kind === 'opening') {
        g.phase.bytes += bytes.byteLength
        if (g.phase.remote.length >= 4096 || g.phase.bytes > 16 * MIB) {
          retire(g)
          return false
        }
        g.phase.remote.push(bytes.slice())
        return true
      }
      if (g.phase.kind !== 'ready') return false
      return send(g, { op: 'update', bytes: bytes.slice() })
    },
  }
}
