import type { Cancel, Time } from '../clock'
import type { AccountSession } from '../client/session'
import { connectivity } from '../platform/offline_status'

export interface QueuedLetter {
  id: string
  at: number
  subject: string
  kind: 'plain' | 'sealed' | 'forward'
  status: 'waiting' | 'offline' | 'sending' | 'sent' | 'failed' | 'expired'
}

type Task = {
  row: QueuedLetter
  send?: () => Promise<unknown>
  cancel?: Cancel
}

const books = new WeakMap<AbortSignal, Map<string, DeviceQueue>>()
const day = 86_400_000

// A delivery belongs to the exact login which approved it. Nothing is serialized:
// peer grants, ciphertext and local files do not become server drafts.
export class DeviceQueue {
  private tasks = new Map<string, Task>()
  private listeners = new Set<() => void>()
  private snapshot: readonly QueuedLetter[] = []
  private unwatch?: Cancel
  constructor(
    private clock: Time,
    private session: AbortSignal,
    private online = connectivity.get
  ) {
    session.addEventListener(
      'abort',
      () => {
        for (const task of this.tasks.values()) task.cancel?.()
        this.tasks.clear()
        this.changed()
        this.listeners.clear()
      },
      { once: true }
    )
  }
  subscribe = (fn: () => void) => {
    this.listeners.add(fn)
    return () => {
      this.listeners.delete(fn)
    }
  }
  get = () => this.snapshot
  private reconnect = () => {
    if (!this.online()) return
    for (const task of this.tasks.values()) {
      if (task.row.status !== 'offline') continue
      task.cancel?.()
      this.arm(task)
    }
  }
  private changed() {
    this.snapshot = Array.from(this.tasks.values(), t => ({ ...t.row })).sort((a, b) => a.at - b.at)
    if (this.snapshot.some(t => t.status === 'offline'))
      this.unwatch ??= connectivity.subscribe(this.reconnect)
    else {
      this.unwatch?.()
      this.unwatch = undefined
    }
    for (const listener of this.listeners) listener()
  }
  add(at: number, kind: QueuedLetter['kind'], subject: string, send: () => Promise<unknown>) {
    this.session.throwIfAborted()
    const now = this.clock.now()
    if (!Number.isSafeInteger(at) || at < now - 1000 || at > now + 365 * day)
      throw new Error('Choose a time in the next year.')
    if (this.tasks.size >= 50) throw new Error('Clear a scheduled Letter on this device first.')
    const id = crypto.randomUUID()
    const task: Task = {
      row: {
        id,
        at,
        kind,
        subject: kind === 'sealed' ? 'Sealed letter' : subject,
        status: 'waiting',
      },
      send,
    }
    this.tasks.set(id, task)
    this.changed()
    this.arm(task)
    return id
  }
  reschedule(id: string, at: number) {
    const task = this.tasks.get(id)
    const now = this.clock.now()
    if (
      this.session.aborted ||
      !task?.send ||
      task.row.kind === 'sealed' ||
      !Number.isSafeInteger(at) ||
      at <= now ||
      at > now + 365 * day
    )
      return false
    task.cancel?.()
    task.row.at = at
    task.row.status = 'waiting'
    this.changed()
    this.arm(task)
    return true
  }
  remove(id: string) {
    const task = this.tasks.get(id)
    if (!task || task.row.status === 'sending') return false
    task.cancel?.()
    this.tasks.delete(id)
    this.changed()
    return true
  }
  private arm(task: Task) {
    if (this.session.aborted || this.tasks.get(task.row.id) !== task || !task.send) return
    const wait = task.row.at - this.clock.now()
    if (wait > 0) {
      task.cancel = this.clock.after(Math.min(wait, 2_147_483_647), () => this.arm(task))
      return
    }
    // Sealed cores carry the reviewed timestamp. Do not submit outside
    // the server's acceptance window or silently rewrite a reviewed letter.
    if (-wait >= (task.row.kind === 'sealed' ? 240_000 : day)) {
      task.send = undefined
      task.row.status = 'expired'
      this.changed()
      return
    }
    if (!this.online()) {
      task.cancel = this.clock.after(15_000, () => this.arm(task))
      if (task.row.status !== 'offline') {
        task.row.status = 'offline'
        this.changed()
      }
      return
    }
    const send = task.send
    task.send = undefined
    task.row.status = 'sending'
    this.changed()
    const finish = (status: 'sent' | 'failed') => {
      if (this.session.aborted) return
      task.row.status = status
      this.changed()
    }
    // A lost response may represent a delivered letter. Never retry a write
    // once it has reached the transport.
    void Promise.resolve()
      .then(() => {
        this.session.throwIfAborted()
        return send()
      })
      .then(
        () => finish('sent'),
        () => finish('failed')
      )
  }
}

export function deviceQueue(account: AccountSession, peer?: string) {
  const session = account.lifetime.sessionMark()
  const slot = peer ? 'peer:' + peer : 'hosted'
  let queues = books.get(session)
  if (!queues) {
    queues = new Map()
    books.set(session, queues)
  }
  let queue = queues.get(slot)
  if (!queue) {
    queue = new DeviceQueue(account.time, session)
    queues.set(slot, queue)
  }
  return queue
}
