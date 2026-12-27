import type { Evidence, ReportForms, ReportRow, Target } from '../api/gen'
import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { p2pName, personName, type NameValue } from '../names'
import type { P2pApp } from '../p2p/app/runtime'
import { shownUser } from '../people'
import { viewCan } from '../p2p/roles'
import type { ReportAbout as RoomAbout } from '../p2p/server/reports'
import { reportManagerBits } from '../p2p/acl/rules'
import { P } from '../p2p/state'
import {
  formFor,
  formIdOf,
  hostedItem,
  p2pForms,
  reasonLabel,
  reasonsOf,
  type ReportAbout,
  type ReportItem,
  type ReportStatus,
} from '../reports'
import { myPerms } from '../selectors'
import { Perm, hasPerm } from '../types'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'
import type { HostedDm } from './place'
import type { ModerationPlace } from './moderation'
import type { Message } from '../types'
import { ops } from '../api/gen'

// Reports in a server, a room or a DM: who may send one and who handles them, how many wait,
// sending one, and the list a moderator works through. Hosted reports live on the instance; a P2P
// room's go to its moderators' devices. An optional separate badge report can reach the issuer.
// A hosted DM's report goes to the instance, with signed proof for encrypted messages.

// Where a report is sent from.
export type ReportPlace = ModerationPlace | HostedDm

export interface ReportsState {
  ready: boolean
  canReport: boolean
  canManage: boolean
  // Open or in review, for those who handle them; on P2P for a reporter, the ones still waiting
  // for a moderator to come online.
  open: number
  // Changes whenever the list changes.
  rev: number
  // What a moderator may do from a report here.
  rights: ReportRights
}

export interface ReportRights {
  ban: boolean
  timeout: boolean
  remove: boolean
  // Hosted only: mute the reporter, pass the report on to the instance, add notes.
  mute: boolean
  escalate: boolean
  notes: boolean
}

const NO_RIGHTS: ReportRights = {
  ban: false,
  timeout: false,
  remove: false,
  mute: false,
  escalate: false,
  notes: false,
}

// A report as the panel draws it.
export interface ShownReport extends ReportItem {
  fromName: NameValue | null
  targetName: NameValue | null
  // The reported message, where this side knows it without asking.
  messageId: string | null
}

export type Sent = { ok: true; line: string } | { ok: false; error: string }

export interface Reports {
  state: Live<ReportsState>
  forms: () => Promise<ReportForms>
  badge?: (about: ReportAbout) => Promise<{ host: string; target: Target } | null>
  // What the dialog tells the reporter before sending a report about `about`, if anything.
  notice: (about: ReportAbout) => string | null
  send: (about: ReportAbout, reason: string, note: string, context: boolean) => Promise<Sent>
  load: () => Promise<ShownReport[]>
  setStatus: (id: string, status: ReportStatus) => Promise<string | null>
  // Deletes the reported message and resolves the report.
  remove: (r: ShownReport) => Promise<string | null>
  muteReporter: (r: ShownReport) => Promise<string | null>
  escalate: (r: ShownReport, note: string) => Promise<string | null>
  addNote: (r: ShownReport, text: string) => Promise<string | null>
}

// A report row of the instance as the lists draw it.
export const shownRow = (r: ReportRow): ShownReport => ({
  ...hostedItem(r),
  fromName: r.reporter ? personName(shownUser(r.reporter, null)) : null,
  targetName: r.target ? personName(shownUser(r.target, null)) : null,
  messageId: null,
})

const HOSTED_ONLY = 'Not available in P2P servers'
const SERVERS_ONLY = 'Not available in direct messages'

export const REVEALS = 'Moderators will see this message and the context you include.'

const WAITING: ReportsState = {
  ready: false,
  canReport: false,
  canManage: false,
  open: 0,
  rev: 0,
  rights: NO_RIGHTS,
}

const errorOf = (e: unknown, fallback: string) =>
  e instanceof Error && e.message ? e.message : fallback

export const SENT = 'Report sent. Moderators will look at it.'
export const QUEUED =
  "Report saved. No moderator is online now, so it's sent when one is, for up to 7 days."

// Counts kept beside a Live: fetched when `rev` moves, told to whoever listens.
const counter = () => {
  let open = 0
  let at: number | null = null
  const heard = new Set<() => void>()
  return {
    open: () => open,
    want: (rev: number, fetch: () => Promise<number>) => {
      if (at === rev) return
      at = rev
      void fetch().then(
        n => {
          if (at !== rev || n === open) return
          open = n
          for (const fn of heard) fn()
        },
        () => {}
      )
    },
    listen: (fn: () => void) => {
      heard.add(fn)
      return () => void heard.delete(fn)
    },
  }
}

const hosted = (account: AccountSession, server: string): Reports => {
  const { store } = account
  const count = counter()
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          s.servers[server],
          myPerms(s, server),
          !!s.me && !s.guest && s.settings.server_reports,
          s.reportsRev[server] ?? 0,
          count.open(),
        ] as const
      },
      ([detail, perms, may, rev, open]): ReportsState => {
        if (detail === undefined) return WAITING
        const canManage = hasPerm(perms, Perm.ManageReports)
        if (canManage)
          count.want(rev, () =>
            sendTo(account, ask.call(ops.server_open, { path: { name: server } })).then(o => o.open)
          )
        const rights: ReportRights = canManage
          ? {
              ban: hasPerm(perms, Perm.BanMembers),
              timeout: hasPerm(perms, Perm.TimeoutMembers),
              remove: hasPerm(perms, Perm.DeleteMessages),
              mute: true,
              escalate: true,
              notes: true,
            }
          : NO_RIGHTS
        return { ready: true, canReport: may, canManage, open: canManage ? open : 0, rev, rights }
      }
    )
  const targetOf = (about: ReportAbout): Target =>
    about.kind === 'message'
      ? { kind: 'message', id: Number(about.id), server }
      : about.kind === 'member'
        ? { kind: 'member', server, username: about.who }
        : { kind: 'server', server }
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const a = store.subscribe(changed)
        const b = count.listen(changed)
        return () => {
          a()
          b()
        }
      },
    },
    forms: () => sendTo(account, ask.call(ops.get_forms, {})),
    notice: () => null,
    send: async (about, reason, note, context) => {
      try {
        await sendTo(
          account,
          ask.call(ops.create_report, {
            body: {
              to: about.kind === 'server' ? 'instance' : 'server',
              target: targetOf(about),
              form: formIdOf(about.kind),
              reason,
              ...(note.trim() ? { note: note.trim() } : {}),
              ...(about.kind === 'message' && context ? { context: 10 } : {}),
            },
          })
        )
        return { ok: true, line: SENT }
      } catch (e) {
        return { ok: false, error: errorOf(e, "Couldn't send the report.") }
      }
    },
    load: async () => {
      const page = await sendTo(account, ask.serverReports(server))
      return page.items.map(shownRow)
    },
    setStatus: async (id, status) => {
      try {
        await sendTo(account, ask.setReportStatus(Number(id), status))
        return null
      } catch (e) {
        return errorOf(e, "Couldn't change the report.")
      }
    },
    remove: r =>
      act(async () => {
        const detail = await sendTo(
          account,
          ask.call(ops.get_report, { path: { id: Number(r.id) } })
        )
        const id = detail.snapshot.message?.id
        if (id === undefined) throw new Error('That message is gone')
        await sendTo(account, ask.call(ops.delete_message, { path: { id } }))
        await sendTo(account, ask.setReportStatus(Number(r.id), 'resolved', 'delete'))
      }),
    muteReporter: r =>
      act(async () => {
        if (!r.from) throw new Error('This report doesn’t say who sent it')
        await sendTo(
          account,
          ask.call(ops.mute_reporter, { path: { name: server, username: r.from } })
        )
      }),
    escalate: (r, note) =>
      act(() =>
        sendTo(
          account,
          ask.call(ops.escalate, {
            path: { id: Number(r.id) },
            body: note.trim() || undefined ? { note: note.trim() || undefined } : {},
          })
        )
      ),
    addNote: (r, text) =>
      act(() =>
        sendTo(
          account,
          ask.call(ops.add_note, { path: { id: Number(r.id) }, body: { text: text.trim() } })
        )
      ),
  }
}

// Runs a moderator's step: null once it is done, else what went wrong.
const act = async (step: () => Promise<unknown>) => {
  try {
    await step()
    return null
  } catch (e) {
    return errorOf(e, "Couldn't do that.")
  }
}

const excerptOf = (c: Record<string, unknown> | null | undefined) =>
  typeof c?.body === 'string' ? Array.from(c.body).slice(0, 200).join('') : ''

const peer = (app: P2pApp, room: string): Reports => {
  const { useP2p, p2pServer } = app
  const count = counter()
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        return [s.servers[room], p2pServer.reportsRev(), count.open()] as const
      },
      ([v, rev, open]): ReportsState => {
        if (!v) return WAITING
        const joined = v.me === 'join'
        const canManage = joined && viewCan(v, reportManagerBits(v.rules))
        if (joined)
          count.want(rev, async () =>
            canManage
              ? (await p2pServer.reports(room)).filter(
                  r => r.status === 'open' || r.status === 'in_review'
                ).length
              : p2pServer.queuedReports(room)
          )
        const rights: ReportRights = canManage
          ? {
              ...NO_RIGHTS,
              ban: viewCan(v, P.Ban),
              timeout: viewCan(v, P.TimeoutMembers) && v.timeouts === true,
              remove: viewCan(v, P.ManageMessages),
            }
          : NO_RIGHTS
        return { ready: true, canReport: joined, canManage, open, rev, rights }
      }
    )
  const aboutOf = (about: ReportAbout): RoomAbout =>
    about.kind === 'message'
      ? { kind: 'message', id: about.id, ch: about.channel }
      : about.kind === 'member'
        ? { kind: 'member', ik: about.who }
        : { kind: 'server' }
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const a = useP2p.subscribe(changed)
        const b = count.listen(changed)
        return () => {
          a()
          b()
        }
      },
    },
    forms: async () => p2pForms(),
    badge: about => p2pServer.reportBadge(room, aboutOf(about)),
    notice: () => null,
    send: async (about, reason, note) => {
      const took = await p2pServer.report(room, aboutOf(about), reason, note)
      if (took === null) return { ok: false, error: "Couldn't send the report." }
      return { ok: true, line: took > 0 ? SENT : QUEUED }
    },
    load: async () =>
      (await p2pServer.reports(room)).map(r => {
        const target =
          r.about.kind === 'member'
            ? r.about.ik
            : r.about.kind === 'message'
              ? (r.ev?.ev.a ?? null)
              : null
        return {
          id: r.id,
          at: r.at,
          from: r.auto ? null : r.from,
          automation: r.automation,
          about: r.about.kind,
          target,
          excerpt: excerptOf(r.ev?.c),
          reason: reasonLabel(reasonsOf(formFor(p2pForms(), r.about.kind)), r.reason),
          note: r.note,
          status: r.status,
          fromName: r.auto ? null : p2pName(app.memberName(room, r.from)),
          targetName: target ? p2pName(app.memberName(room, target)) : null,
          messageId: r.about.kind === 'message' ? r.about.id : null,
        }
      }),
    setStatus: async (id, status) => {
      await p2pServer.setReportStatus(id, status)
      return null
    },
    remove: async r => {
      if (!r.messageId) return 'That message is gone'
      if ((await p2pServer.removeMessage(room, r.messageId)) === null) return "Couldn't do that."
      await p2pServer.setReportStatus(r.id, 'resolved')
      return null
    },
    muteReporter: async () => HOSTED_ONLY,
    escalate: async () => HOSTED_ONLY,
    addNote: async () => HOSTED_ONLY,
  }
}

// Message `id` of DM `dm` as this tab holds it, and the up to `CONTEXT` messages before it.
const CONTEXT = 10
const heldIn = (lists: Record<string, Message[]>, dm: number, id: number) => {
  for (const list of Object.values(lists)) {
    const m = list.find(x => x.id === id && x.dm_id === dm)
    if (m)
      return {
        m,
        before: list
          .filter(x => x.dm_id === dm && x.id < id)
          .sort((a, b) => a.id - b.id)
          .slice(-CONTEXT),
      }
  }
  return null
}

// A hosted DM's messages go to the instance; nobody handles them here.
const direct = (account: AccountSession, dm: number): Reports => {
  const { store } = account
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [!!s.me && !s.guest && !!s.settings.instance_reports] as const
      },
      ([may]): ReportsState => ({
        ready: true,
        canReport: may,
        canManage: false,
        open: 0,
        rev: 0,
        rights: NO_RIGHTS,
      })
    )
  const held = (about: ReportAbout) =>
    about.kind === 'message' ? heldIn(store.getState().messages, dm, Number(about.id)) : null
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    forms: () => sendTo(account, ask.call(ops.get_forms, {})),
    notice: about => (held(about)?.m.e2ee ? REVEALS : null),
    send: async (about, reason, note, context) => {
      const at = held(about)
      if (about.kind !== 'message' || !at) return { ok: false, error: 'That message is gone' }
      try {
        const evidence: Evidence | null = at.m.e2ee
          ? await store.getState().e2eeEvidence(at.m, context ? at.before : [])
          : null
        if (at.m.e2ee && !evidence)
          return { ok: false, error: "This message couldn't be opened on this device." }
        await sendTo(
          account,
          ask.call(ops.create_report, {
            body: {
              to: 'instance',
              target: { kind: 'message', id: at.m.id },
              form: formIdOf('message'),
              reason,
              ...(note.trim() ? { note: note.trim() } : {}),
              ...(context ? { context: CONTEXT } : {}),
              ...(evidence ? { evidence } : {}),
            },
          })
        )
        return { ok: true, line: SENT }
      } catch (e) {
        return { ok: false, error: errorOf(e, "Couldn't send the report.") }
      }
    },
    load: async () => [],
    setStatus: async () => SERVERS_ONLY,
    remove: async () => SERVERS_ONLY,
    muteReporter: async () => SERVERS_ONLY,
    escalate: async () => SERVERS_ONLY,
    addNote: async () => SERVERS_ONLY,
  }
}

// Reports in a server, a room or a hosted DM. A P2P DM has nobody to report to.
export const reports = defineFeature<Reports>('reports', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: place => direct(place.account, place.dmId),
  p2pDm: () => notInDms(),
})
