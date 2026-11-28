import type { ReportForms, Target } from '../api/gen'
import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { p2pName, personName, type NameValue } from '../names'
import type { P2pApp } from '../p2p/app/runtime'
import { shownUser } from '../people'
import { viewCan } from '../p2p/roles'
import type { ReportAbout as RoomAbout } from '../p2p/server/reports'
import { MOD_BITS, REPORTS } from '../p2p/state'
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

// Reports in a server or a room: who may send one and who handles them, how many wait, sending
// one, and the list a moderator works through. Hosted reports live on the instance; a P2P room's
// go to its moderators' devices and never reach the instance.

export interface ReportsState {
  ready: boolean
  canReport: boolean
  canManage: boolean
  // Open or in review, for those who handle them; on P2P for a reporter, the ones still waiting
  // for a moderator to come online.
  open: number
  // Changes whenever the list changes.
  rev: number
}

// A report as the panel draws it.
export interface ShownReport extends ReportItem {
  fromName: NameValue | null
  targetName: NameValue | null
}

export type Sent = { ok: true; line: string } | { ok: false; error: string }

export interface Reports {
  state: Live<ReportsState>
  forms: () => Promise<ReportForms>
  send: (about: ReportAbout, reason: string, note: string, context: boolean) => Promise<Sent>
  load: () => Promise<ShownReport[]>
  setStatus: (id: string, status: ReportStatus) => Promise<string | null>
}

const WAITING: ReportsState = { ready: false, canReport: false, canManage: false, open: 0, rev: 0 }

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
          count.want(rev, () => sendTo(account, ask.serverOpenReports(server)).then(o => o.open))
        return { ready: true, canReport: may, canManage, open: canManage ? open : 0, rev }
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
    forms: () => sendTo(account, ask.reportForms()),
    send: async (about, reason, note, context) => {
      try {
        await sendTo(
          account,
          ask.sendReport({
            to: about.kind === 'server' ? 'instance' : 'server',
            target: targetOf(about),
            form: formIdOf(about.kind),
            reason,
            ...(note.trim() ? { note: note.trim() } : {}),
            ...(about.kind === 'message' && context ? { context: 10 } : {}),
          })
        )
        return { ok: true, line: SENT }
      } catch (e) {
        return { ok: false, error: errorOf(e, "Couldn't send the report.") }
      }
    },
    load: async () => {
      const page = await sendTo(account, ask.serverReports(server))
      return page.items.map(r => ({
        ...hostedItem(r),
        fromName: r.reporter ? personName(shownUser(r.reporter, null)) : null,
        targetName: r.target ? personName(shownUser(r.target, null)) : null,
      }))
    },
    setStatus: async (id, status) => {
      try {
        await sendTo(account, ask.setReportStatus(Number(id), status))
        return null
      } catch (e) {
        return errorOf(e, "Couldn't change the report.")
      }
    },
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
        const canManage = joined && viewCan(v, MOD_BITS | REPORTS)
        if (joined)
          count.want(rev, async () =>
            canManage
              ? (await p2pServer.reports(room)).filter(
                  r => r.status === 'open' || r.status === 'in_review'
                ).length
              : p2pServer.queuedReports(room)
          )
        return { ready: true, canReport: joined, canManage, open, rev }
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
          from: r.from,
          about: r.about.kind,
          target,
          excerpt: excerptOf(r.ev?.c),
          reason: reasonLabel(reasonsOf(formFor(p2pForms(), r.about.kind)), r.reason),
          note: r.note,
          status: r.status,
          fromName: p2pName(app.memberName(room, r.from)),
          targetName: target ? p2pName(app.memberName(room, target)) : null,
        }
      }),
    setStatus: async (id, status) => {
      await p2pServer.setReportStatus(id, status)
      return null
    },
  }
}

// Reports in a server or a room; DMs report to the instance, not here.
export const reports = defineFeature<Reports>('reports', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
