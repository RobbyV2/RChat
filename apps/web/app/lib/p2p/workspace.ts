import { isRecord } from '../bytes'
import { canSend, canView, everyoneSees, readsHistory } from './acl/rules'
import type { Summary } from './acl/summary'
import { sizeOf } from './content'
import { serverWire } from './db'
import { expired } from './disappear'
import { LIMITS2 } from './event_v2'
import { waits } from './server/admission'
import { verifying } from './server/checkpoints'
import type { ServerCtx } from './server/context'
import { newShortId, ServerError } from './server/types'
import { can, chanFactsOf, channelsOf, historyOf, isOwner, P, timedOut } from './state'
import {
  installations,
  MAX_BYTES,
  MAX_OPS,
  MAX_RECORDS,
  parseOp,
  project,
  type Change,
  type Installation,
  type WorkspaceEvent,
  type WorkspaceRow,
} from './workspace/model'

export interface WorkspaceApp extends Installation {
  writable: boolean
  rows: WorkspaceRow[]
}
export interface Workspace {
  manage: boolean
  channels: { id: string; name: string }[]
  apps: WorkspaceApp[]
  unavailable: Pick<Installation, 'template' | 'id'>[]
  full: boolean
}
type Current = (channel?: string) => boolean
const denied = () => new ServerError('This workspace is no longer available.')
const stale = () => new ServerError('The workspace changed. Reload it and try again.')
const appRange = (room: string) => IDBKeyRange.bound([room, 'app', ''], [room, 'app', '\uffff'])

// The room evaluator owns the signed ACL. A cached summary or an unverified
// checkpoint alone is insufficient to read records or start a new write.
function access(cx: ServerCtx, room: string, current: Current) {
  const rt = cx.rt(room)
  if (
    !rt ||
    cx.stopped ||
    !cx.started ||
    cx.deps.node.moved ||
    cx.frozen(room) ||
    verifying(cx, room) ||
    !current()
  )
    throw denied()
  const s = cx.sumOf(room)
  const member = (id: string) => {
    const user = s.members[id]
    return (
      user?.m === 'join' &&
      !user.waits &&
      (isOwner(s, id) || (rt.roster !== undefined && !waits(s, rt.roster?.role ?? null, id)))
    )
  }
  if (!member(cx.me) || timedOut(s, cx.me, cx.clock.now())) throw denied()
  const installed = installations(s.settings)
  if (!installed) throw new ServerError('These workspace settings need a newer app.')
  const facts = chanFactsOf(s)
  const channels = channelsOf(s, cx.local.display).filter(
    c =>
      c.kind === 'text' &&
      !c.sensitive &&
      !c.disappear_seconds &&
      !c.slow &&
      s.intake?.[c.id]?.members !== false &&
      everyoneSees(facts, c.id) &&
      canView(facts, cx.me, c.id) &&
      current(c.id) &&
      historyOf(s) === 'shared' &&
      readsHistory(facts, cx.me, c.id, false)
  )
  const publicChannel = (ch: string) => channels.some(c => c.id === ch)
  const mayPost = (id: string, ch: string) =>
    member(id) && publicChannel(ch) && canSend(facts, id, ch) && !timedOut(s, id, cx.clock.now())
  const manage = !rt.conflict && (isOwner(s, cx.me) || can(s, cx.me, P.ManageServer))
  return { installed, channels, publicChannel, mayPost, manage, writable: !rt.conflict }
}

// Only existing signed, admitted room events enter the projection. The index
// gives candidate ids, never authority. Recheck the wire, the resolver's current
// verdict (including removal and revoked devices), and the viewer's history.
async function read(cx: ServerCtx, room: string, current: Current): Promise<Workspace> {
  await cx.ensureRt(room).loading
  const gate = access(cx, room, current)
  const apps = gate.installed.filter(app => gate.publicChannel(app.ch))
  const range = appRange(room)
  const count = await cx.db.countFromIndex('events', 'room_type_sort', range)
  const held =
    apps.length && count <= MAX_OPS
      ? await cx.db.getAllFromIndex('events', 'room_type_sort', range, MAX_OPS + 1)
      : []
  // Never show a truncated log as if it were complete. An omitted operation
  // could have removed a record. Managers can still retire the installation.
  const over = count > MAX_OPS || held.length > MAX_OPS
  const incomplete = new Set(
    held.filter(r => r.layer === 'c' && (r.evicted || r.unreadable)).map(r => r.chan)
  )
  const events: WorkspaceEvent[] = []
  for (let start = 0; !over && start < held.length; start += 64) {
    const rows = held
      .slice(start, start + 64)
      .filter(
        row =>
          row.layer === 'c' &&
          !row.imp &&
          !row.unreadable &&
          !row.purged &&
          !row.redacted &&
          !row.evicted &&
          !expired(row, cx.clock.now()) &&
          row.chan &&
          gate.publicChannel(row.chan)
      )
    const ids = rows.map(row => row.id)
    if (!ids.length) continue
    const [checks, shown, history] = await Promise.all([
      cx.host.check(room, rows.map(serverWire)),
      cx.host.display(room, ids, cx.me),
      cx.host.history(room, cx.me, ids),
    ])
    if (!checks) throw denied()
    rows.forEach((row, i) => {
      const check = checks[i]
      if (
        !check?.ok ||
        check.id !== row.id ||
        !shown[i] ||
        shown[i].hidden ||
        shown[i].guest ||
        !history[i]
      )
        return
      const { ev, c } = check.wire
      if (
        !c ||
        ev.L !== 'c' ||
        ev.t !== 'app' ||
        ev.srv !== room ||
        ev.a !== row.sender ||
        ev.dev !== row.dev ||
        typeof c.ch !== 'string' ||
        c.ch !== row.chan ||
        !gate.mayPost(ev.a, c.ch) ||
        sizeOf(c) > MAX_BYTES
      )
        return
      events.push({ id: check.id, author: ev.a, ts: ev.ts, body: c })
    })
  }
  const fresh = access(cx, room, current)
  const full = count >= MAX_OPS || held.length >= MAX_OPS
  const visible = apps.filter(
    a => !over && !incomplete.has(undefined) && !incomplete.has(a.ch) && fresh.publicChannel(a.ch)
  )
  return {
    full,
    manage: fresh.manage,
    channels: fresh.channels.map(({ id, name }) => ({ id, name })),
    unavailable: fresh.manage
      ? fresh.installed
          .filter(a => !visible.some(v => v.id === a.id))
          .map(({ id, template }) => ({ id, template }))
      : [],
    apps: visible.map(app => ({
      ...app,
      writable: !full && fresh.writable && fresh.mayPost(cx.me, app.ch),
      rows: project(app, events),
    })),
  }
}

export function list(cx: ServerCtx, room: string, current: Current) {
  return cx.locked(room, () => read(cx, room, current))
}

function settings(s: Summary, apps: Installation[]) {
  const prior = s.settings
  const parts = isRecord(prior?.parts) ? prior.parts : {}
  const next = { ...prior, parts: { ...parts, app: { format: 1, apps } } }
  if (!installations(next) || sizeOf(next) > LIMITS2.aclContent)
    throw new ServerError('This public app cannot be added to the room settings.')
  return next
}

export function write(cx: ServerCtx, room: string, change: Change, current: Current) {
  const signer = cx.me
  const live: Current = ch => cx.me === signer && current(ch)
  return cx.locked(room, async () => {
    await cx.ensureRt(room).loading
    if (change.op === 'install' || change.op === 'remove') {
      if (!access(cx, room, live).manage)
        throw new ServerError('You need Manage server to change installed apps.')
      if (
        change.op === 'install' &&
        (await cx.db.countFromIndex('events', 'room_type_sort', appRange(room))) >= MAX_OPS
      )
        throw new ServerError('This workspace has reached its event limit.')
      return cx.emitNow(room, 'settings', () => {
        const gate = access(cx, room, live)
        if (!gate.manage) throw new ServerError('You need Manage server to change installed apps.')
        const apps = gate.installed
        if (change.op === 'install') {
          if (!gate.publicChannel(change.ch) || apps.some(a => a.template === change.template))
            throw stale()
          return settings(cx.sumOf(room), [
            ...apps,
            { id: newShortId(), template: change.template, ch: change.ch },
          ])
        }
        if (!apps.some(a => a.id === change.app)) throw stale()
        return settings(
          cx.sumOf(room),
          apps.filter(a => a.id !== change.app)
        )
      })
    }

    const page = await read(cx, room, live)
    const app = page.apps.find(item => item.id === change.app)
    if (!app) throw stale()
    if (!app.writable) throw new ServerError('You cannot write to this workspace.')
    const base = { ch: app.ch, a: app.id }
    let body
    let afterMs
    if (change.op === 'create') {
      if (app.rows.length >= MAX_RECORDS)
        throw new ServerError('This app has reached its record limit.')
      if (
        app.template === 'poll' &&
        app.rows.some(row => row.author === cx.me && row.values.proposal === change.values.proposal)
      )
        throw new ServerError('You already voted. Edit your vote instead.')
      body = { ...base, k: 'w', v: 1, values: change.values }
    } else {
      if (change.op !== 'edit' && change.op !== 'delete') throw denied()
      const row = app.rows.find(row => row.id === change.id)
      if (!row || row.revision !== change.revision) throw stale()
      if (row.author !== cx.me) throw new ServerError('Only the author may change this record.')
      const link = { ...base, rec: row.id, prev: row.head, v: row.version + 1 }
      afterMs = row.updated
      body =
        change.op === 'delete' ? { ...link, k: 'd' } : { ...link, k: 'w', values: change.values }
    }
    const checked = parseOp(app, body)
    if (!checked || sizeOf(checked) > MAX_BYTES)
      throw new ServerError('Check the fields and size of this record.')
    return cx.emitNow(
      room,
      'app',
      () => {
        const gate = access(cx, room, live)
        if (
          !gate.writable ||
          !gate.mayPost(cx.me, app.ch) ||
          !gate.installed.some(
            a => a.id === app.id && a.template === app.template && a.ch === app.ch
          )
        )
          throw denied()
        return checked
      },
      { L: 'c', afterMs }
    )
  })
}
