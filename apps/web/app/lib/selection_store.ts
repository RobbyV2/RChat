import { background, statusOf } from './api_errors'
import { ownLoad } from './own_loads'
import type { AccountSession } from './client/session'
// The store's message selection actions, bulk delete jobs and their events, kept apart from
// store.ts. The rules of what is picked live in `selection.ts`.

import type { BulkDeleteReq } from './api'

import { Ended, shownKey } from './slices/ctx'
import { canForward } from './forward'
import { messageLinkUrl } from './message_links'
import { canPin, isPinned } from './pins'
import { draftSwitches } from './place/features'
import { chunked } from './reads'
import { copyText } from './clipboard'
import { sharing } from './platform'
import { channelCan, messageServer, outranksMember } from './selectors'
import {
  EXPORT_VERSION,
  clear,
  deleteAllBody,
  deleteAuthorBody,
  deleteBody,
  deleteCounts,
  deleteHeldBody,
  emptySelection,
  exported,
  isSelected,
  plainText,
  rangeTap,
  ruleAuthor,
  selectAll,
  selectAuthor,
  selectRange,
  selectedIn,
  toggle,
  type PickKey,
  type PickRow,
  type Selection,
} from './selection'
import { fromStore } from './place/live'
import { offeredPicking, type PickCount, type PickRule, type Picking } from './selection_source'
import type { RChatState } from './store_types'
import type { BulkJob, Message, WsEvent } from './types'
import { time } from './platform/time'
import { sleep } from './clock'
import { ops } from './api/gen'
import { EXPORT_PAGE, EXPORT_MAX, exportBackoff } from './selection_pages'
export { EXPORT_PAGE, EXPORT_MAX, exportBackoff }

type SetState = (partial: Partial<RChatState> | ((s: RChatState) => Partial<RChatState>)) => void

export interface SelectionDeps {
  acct: AccountSession
  set: SetState
  get: () => RChatState
  toast: (text: string, name?: string) => void
  fail: (e: unknown) => void
  // Drops deleted messages from every list, as `messages_deleted` does.
  dropDeleted: (ids: number[], threadRootId: number | null, server: string | null) => void
}

// Pins and unpins at most this many messages at once.
export const PIN_MAX = 25
export const IDS_MAX = 200
export const EXCEPT_MAX = 1000

export const selectionInitial = () => ({
  selection: null as Selection | null,
  selectAnchor: null as { scope: string; id: PickKey } | null,
  bulkJobs: {} as Record<string, BulkJob>,
  selectionBusy: null as string | null,
})

// Where a scope is: its server and channel (channels and threads), whether it is a DM, and how
// the confirm text names it.
export interface ScopePlace {
  server: string | null
  channelId: number | null
  dm: boolean
  where: string
  root: Message | null
}

export const scopePlace = (s: RChatState, scope: string): ScopePlace => {
  const id = Number(scope.slice(1))
  if (scope.startsWith('d'))
    return { server: null, channelId: null, dm: true, where: 'in this DM', root: null }
  if (scope.startsWith('t')) {
    const root =
      s.panel?.kind === 'thread' && s.panel.root.id === id
        ? s.panel.root
        : (Object.values(s.messages)
            .flat()
            .find(m => m.id === id) ?? null)
    return {
      server: root ? messageServer(s, root) : null,
      channelId: root?.channel_id ?? null,
      dm: false,
      where: 'in this thread',
      root,
    }
  }
  for (const [server, detail] of Object.entries(s.servers)) {
    const channel = detail.channels.find(c => c.id === id)
    if (channel)
      return { server, channelId: id, dm: false, where: `in #${channel.name}`, root: null }
  }
  return { server: null, channelId: null, dm: false, where: 'here', root: null }
}

// Whether the viewer may delete other people's messages in `scope`.
export const moderates = (s: RChatState, scope: string) => {
  const { server, channelId, dm } = scopePlace(s, scope)
  return !dm && server !== null && channelCan(s, server, channelId).manage
}

// Whether the viewer may delete `m` in `scope`: their own message, or as a moderator one whose
// author they rank above.
export const canDeleteIn = (s: RChatState, scope: string, m: Message) => {
  if (s.me === null || s.guest) return false
  if (m.author.username === s.me.username) return true
  const { server, channelId, dm } = scopePlace(s, scope)
  return (
    !dm &&
    server !== null &&
    channelCan(s, server, channelId).manage &&
    outranksMember(s, server, m.author.username)
  )
}

export const canPinIn = (s: RChatState, scope: string, adding: boolean) => {
  if (!s.me || s.guest || scope.startsWith('t')) return false
  if (adding && draftSwitches(s, scope).part('pins') === null) return false
  const { server, channelId, dm } = scopePlace(s, scope)
  if (dm) return true
  const can = channelCan(s, server, channelId)
  return server !== null && s.me.servers.some(x => x.name === server) && can.pin && can.send
}

const NO_ROWS: Message[] = []

export const scopeList = (s: RChatState, scope: string): Message[] => s.messages[scope] ?? NO_ROWS

// A loaded row with the id it is picked by.
export interface Keyed extends PickRow {
  m: Message
}

// The rows of a list that can be picked, in order.
export const keyedRows = (src: Picking): Keyed[] =>
  src.rows.get().flatMap(m => {
    const id = src.key(m)
    return id === null ? [] : [{ id, author: m.author, m }]
  })

// What the hosted slice does for a list of its own account.
interface HostedHooks {
  noteJob: (job: BulkJob) => void
  dropDeleted: SelectionDeps['dropDeleted']
}
const hooks = new WeakMap<AccountSession, HostedHooks>()
const hostedLists = new WeakMap<AccountSession, Map<string, Picking>>()

// A list of an instance (`c{channel}`, `t{thread root}`, `d{dm}`) as a selection reads it.
const hostedPicking = (acct: AccountSession, scope: string): Picking => {
  let known = hostedLists.get(acct)
  if (!known) hostedLists.set(acct, (known = new Map()))
  const have = known.get(scope)
  if (have) return have
  const { store, api } = acct
  const { live } = acct.lifetime
  const state = () => store.getState()
  const asked = (rule: PickRule): BulkDeleteReq => ({
    scope,
    all: true,
    ...(rule.except ? { except: rule.except as number[] } : {}),
    ...(rule.author === null ? {} : { author: rule.author }),
  })
  const made: Picking = {
    scope: () => {
      const { view, panel } = state()
      const key = shownKey(acct, view)
      if (key && panel?.kind === 'thread' && scope === `t${panel.root.id}`) return scope
      return key === scope ? scope : null
    },
    rows: fromStore(store, s => scopeList(s, scope)),
    key: m => m.id,
    me: () => state().me?.username ?? null,
    moderates: () => moderates(state(), scope),
    canDelete: m => canDeleteIn(state(), scope, m),
    dm: () => scopePlace(state(), scope).dm,
    where: () => scopePlace(state(), scope).where,
    handles: true,
    exceptMax: EXCEPT_MAX,
    can: { pin: true, links: true, forward: true, pages: true },
    count: async rule => {
      const r = await live(api.call(ops.bulk_delete, { body: { ...asked(rule), dry_run: true } }))
      return { total: r.total, deletable: r.deletable, atLeast: false, upto: r.upto }
    },
    remove: async keys => {
      const threadRootId = scope.startsWith('t') ? Number(scope.slice(1)) : null
      let deleted = 0
      for (const part of chunked(keys as number[], IDS_MAX)) {
        const r = await live(api.call(ops.bulk_delete, { body: { scope, ids: part } }))
        hooks.get(acct)?.dropDeleted(r.ids, threadRootId, scopePlace(state(), scope).server)
        deleted += r.deleted
      }
      return deleted
    },
    // Starts the job for what the dry run counted: nothing newer than `upto`.
    removeAll: async (rule, counted) => {
      const req = asked(rule)
      if (counted.upto !== null && counted.upto !== undefined) req.before = counted.upto + 1
      const r = await live(api.call(ops.bulk_delete, { body: req }))
      if (r.job) hooks.get(acct)?.noteJob(r.job)
      return null
    },
  }
  known.set(scope, made)
  return made
}

// The list a scope names for an account: the one its place offered, else the instance's own.
export const pickingFor = (acct: AccountSession, scope: string): Picking =>
  offeredPicking(acct, scope) ?? hostedPicking(acct, scope)

// The loaded rows picked in the account's current selection, in list order.
export const pickedMessages = (acct: AccountSession): Message[] => {
  const sel = acct.store.getState().selection
  return sel ? selectedIn(sel, keyedRows(pickingFor(acct, sel.scope))).map(r => r.m) : []
}

const stamp = (ts: number) => new Date(ts * 1000).toLocaleString()

const day = () => new Date(time().now()).toISOString().slice(0, 10)

const fileName = (scope: string, ext: string) => `messages-${scope}-${day()}.${ext}`

const plural = (n: number, word: string) =>
  `${n.toLocaleString('en-US')} ${word}${n === 1 ? '' : 's'}`

export const selectionSlice = (d: SelectionDeps) => {
  const { acct } = d
  const { canView, instanceTarget } = acct.viewing
  const api = acct.api
  const { live, sessionMark } = acct.lifetime
  const fetchPage = (scope: string, after: number) => {
    const id = Number(scope.slice(1))
    const page = { after, limit: EXPORT_PAGE }
    if (scope.startsWith('c')) return api.channelMessages(id, page)
    if (scope.startsWith('t')) return api.threadMessages(id, page)
    return api.dmMessages(id, page)
  }

  // One export page, tried again (up to 5 times, waiting longer each time) when rate limited.
  // Nothing is asked once the session `at` ended.
  const fetchAfter = async (scope: string, after: number, at: object, visible: () => boolean) => {
    for (let tries = 0; ; tries++) {
      if (at !== sessionMark() || !visible()) throw new Ended('The view ended')
      try {
        return await live(fetchPage(scope, after))
      } catch (e) {
        if (statusOf(e) !== 429 || tries >= 5) throw e
        await sleep(acct.time, exportBackoff.ms * 2 ** tries)
      }
    }
  }

  const { set, get } = d

  const source = (scope: string) => pickingFor(acct, scope)
  const rowOf = (scope: string, m: Message): PickRow | null => {
    const id = source(scope).key(m)
    return id === null ? null : { id, author: m.author }
  }

  const update = (scope: string, fn: (sel: Selection) => Selection) =>
    set(s => {
      const base =
        s.selection?.scope === scope
          ? s.selection
          : emptySelection(scope, s.selectAnchor?.scope === scope ? s.selectAnchor.id : null)
      return { selection: fn(base) }
    })

  // Only a label estimate can replace the selection without changing what is under review.
  const reviews = new WeakMap<Selection, object>()

  // The count for "all", or for all of `author`'s messages.
  const estimate = (scope: string, author: string | null = null) => {
    source(scope)
      .count({ author })
      .then(
        r =>
          set(s => {
            const sel = s.selection
            const same =
              sel?.scope === scope && (author === null ? sel.all : ruleAuthor(sel) === author)
            if (!same || !sel) return {}
            const selection = {
              ...sel,
              estimate: r.atLeast ? r.deletable : r.total,
              atLeast: r.atLeast,
            }
            const review = reviews.get(sel)
            if (review) reviews.set(selection, review)
            return { selection }
          }),
        () => {}
      )
  }

  const noteJob = (job: BulkJob) => {
    const before = get().bulkJobs[job.scope]
    set(s => ({ bulkJobs: { ...s.bulkJobs, [job.scope]: job } }))
    if (job.status === 'running' || before?.status !== 'running' || before.id !== job.id) return
    if (job.status === 'done') d.toast(`Deleted ${plural(job.deleted, 'message')}`)
    else if (job.status === 'cancelled')
      d.toast(`Stopped after deleting ${plural(job.deleted, 'message')}`)
    else get().setError(job.error ?? 'Deleting stopped because of an error')
  }
  hooks.set(acct, { noteJob, dropDeleted: d.dropDeleted })

  // Exports are durable archives. Apply the same rule to picked rows, peer
  // selections and paged exports, including a message still visible at export time.
  const exportable = (m: Message) => m.expires_at == null && !m.e2ee?.timer
  const exportedText = (count: number, omitted: boolean) =>
    count === 0 && omitted
      ? 'Disappearing messages are left out of exports.'
      : `Exported ${plural(count, 'message')}${omitted ? '. Disappearing messages were left out.' : ''}`

  const exportAll = async (sel: Selection, format: 'text' | 'json') => {
    const parts: BlobPart[] = []
    let after = 0
    let count = 0
    let omitted = false
    let first = true
    const at = sessionMark()
    if (format === 'json')
      parts.push(
        `{"version":${EXPORT_VERSION},"scope":${JSON.stringify(sel.scope)},"exported_at":${Math.floor(acct.time.now() / 1000)},"messages":[`
      )
    for (;;) {
      const visible = () => {
        const s = get()
        const { server, root } = scopePlace(s, sel.scope)
        const id =
          root?.channel_id ?? (sel.scope.startsWith('c') ? Number(sel.scope.slice(1)) : null)
        const target = server && id !== null ? instanceTarget(s, server, id) : null
        return s.selection?.scope === sel.scope && (!target || !!canView(target))
      }
      const page = await fetchAfter(sel.scope, after, at, visible)
      if (!visible()) throw new Ended('The view ended')
      const selected = page.filter(m => isSelected(sel, m))
      const kept = selected.filter(exportable)
      omitted ||= kept.length !== selected.length
      if (kept.length) {
        const text =
          format === 'json'
            ? kept.map(m => JSON.stringify(exported(m))).join(',')
            : plainText(kept, stamp)
        parts.push(new Blob([`${first ? '' : format === 'json' ? ',' : '\n\n'}${text}`]))
        first = false
        count += kept.length
        set({ selectionBusy: `Exporting ${count.toLocaleString('en-US')} messages` })
      }
      if (page.length < EXPORT_PAGE || count >= EXPORT_MAX) break
      after = Math.max(...page.map(m => m.id))
    }
    if (format === 'json') parts.push(']}')
    return { blob: new Blob(parts, { type: mime(format) }), count, omitted }
  }

  const mime = (format: 'text' | 'json') =>
    format === 'json' ? 'application/json' : 'text/plain;charset=utf-8'

  const busy = async (label: string, fn: () => Promise<void>) => {
    if (get().selectionBusy) return
    const at = sessionMark()
    set({ selectionBusy: label })
    try {
      await fn()
    } catch (e) {
      d.fail(e)
    } finally {
      if (at === sessionMark()) set({ selectionBusy: null })
    }
  }

  const picked = () => pickedMessages(acct)

  const actions = {
    loadBulkJobs: () => loadJobs(),
    startSelection: (scope: string, m?: Message) => {
      const row = m ? rowOf(scope, m) : null
      update(scope, sel => (row ? toggle(sel, row) : sel))
    },
    exitSelection: () => set({ selection: null }),
    setSelectAnchor: (scope: string, id: PickKey) => set({ selectAnchor: { scope, id } }),
    toggleSelect: (scope: string, m: Message) => {
      const row = rowOf(scope, m)
      if (row) update(scope, sel => toggle(sel, row))
    },
    selectRangeTo: (scope: string, m: Message) => {
      const row = rowOf(scope, m)
      if (row) update(scope, sel => selectRange(sel, keyedRows(source(scope)), row))
    },
    tapSelect: (scope: string, m: Message) => {
      const row = rowOf(scope, m)
      if (row)
        update(scope, sel =>
          sel.ranging ? rangeTap(sel, keyedRows(source(scope)), row) : toggle(sel, row)
        )
    },
    toggleSelectRange: () =>
      set(s =>
        s.selection
          ? { selection: { ...s.selection, ranging: !s.selection.ranging, anchor: null } }
          : {}
      ),
    selectAllMessages: () => {
      const sel = get().selection
      if (!sel) return
      set({ selection: selectAll(sel) })
      estimate(sel.scope)
    },
    selectAuthorMessages: (username: string) => {
      const sel = get().selection
      if (!sel) return
      const next = selectAuthor(sel, username, keyedRows(source(sel.scope)))
      set({ selection: next })
      if (!next.all && next.estimate === null) estimate(sel.scope, username)
    },
    clearSelection: () => set(s => (s.selection ? { selection: clear(s.selection) } : {})),

    askDeleteSelection: () => {
      const s = get()
      const sel = s.selection
      if (!sel || s.selectionBusy) return
      const src = source(sel.scope)
      const me = src.me()
      if (me === null || src.scope() !== sel.scope) return
      const at = sessionMark()
      const review = {}
      reviews.set(sel, review)
      const current = () => {
        const now = get().selection
        return (
          now &&
          reviews.get(now) === review &&
          sessionMark() === at &&
          src.scope() === sel.scope &&
          src.me() === me
        )
      }
      const confirm = (body: string, remove: () => Promise<void>) =>
        get().askConfirm({
          title: 'Delete Messages',
          body,
          confirm: 'Delete',
          action: () =>
            void busy('Deleting messages', async () => {
              if (!current()) return
              await remove()
              if (current()) get().exitSelection()
            }),
        })
      const where = src.where()
      const mod = src.moderates()
      const mine = (r: PickRow) => mod || r.author.username === me
      const rows = selectedIn(sel, keyedRows(src))
      const author = ruleAuthor(sel)
      if (sel.all || author !== null) {
        if (sel.except.size > src.exceptMax) {
          s.setError(
            `Uncheck at most ${src.exceptMax.toLocaleString('en-US')} messages when everything is selected`
          )
          return
        }
        const rule: PickRule = { author, except: [...sel.except] }
        const extra =
          author === null
            ? []
            : rows.filter(r => r.author.username !== author && mine(r)).map(r => r.id)
        void busy('Counting messages', async () => {
          const r: PickCount = await src.count(rule)
          if (!current() || get().confirmSeq !== s.confirmSeq) return
          if (!r.deletable && !extra.length) {
            get().setError('There are no messages here you can delete')
            return
          }
          const body = r.atLeast
            ? deleteHeldBody(r.deletable + extra.length, where, author === me)
            : author === null
              ? deleteAllBody(r.deletable, where)
              : deleteAuthorBody(r.deletable, where, author === me, extra.length)
          confirm(body, async () => {
            const n = extra.length ? await src.remove(extra) : 0
            if (!current()) return
            if (r.deletable) {
              const said = await src.removeAll(rule, r)
              if (said !== null) d.toast(said)
            } else d.toast(`Deleted ${plural(n, 'message')}`)
          })
        })
        return
      }
      const counts = deleteCounts(rows, me, mod)
      const body = deleteBody(counts, src.dm())
      if (!body) {
        s.setError(
          src.dm()
            ? 'You can only delete your own messages here'
            : 'Deleting these messages needs Manage messages'
        )
        return
      }
      const ids = rows.filter(mine).map(r => r.id)
      confirm(body, async () => {
        const n = await src.remove(ids)
        d.toast(`Deleted ${plural(n, 'message')}`)
      })
    },

    pinSelection: (pin: boolean) =>
      busy(pin ? 'Pinning' : 'Unpinning', async () => {
        const s = get()
        const list = picked().filter(canPin)
        if (!s.selection || !source(s.selection.scope).can.pin) return
        if (list.length > PIN_MAX || !canPinIn(s, s.selection.scope, pin)) return
        const at = sessionMark()
        for (const m of list) {
          if (at !== sessionMark()) return
          if (pin && !isPinned(m)) await get().pinMessage(m.id)
          if (!pin && isPinned(m)) await get().unpinMessage(m.id)
        }
      }),

    copySelectionText: () => {
      const sel = get().selection
      const list = picked()
      if (!sel || !list.length) return
      const text = plainText(list, stamp, source(sel.scope).handles)
      void copyText(text, `Copied ${plural(list.length, 'message')}`, acct)
    },

    copySelectionLinks: () => {
      const s = get()
      if (!s.selection || !source(s.selection.scope).can.links) return
      const links = picked().flatMap(message => {
        const path = messageLinkUrl(message, messageServer(s, message), '')
        return path ? [{ path, message }] : []
      })
      if (!links.length) return
      if (links.length === 1) s.copyPlaceClip(links[0].path, links[0].message)
      const urls = links.map(({ path }) => acct.shareOrigin + path)
      void copyText(urls.join('\n'), `Copied ${plural(links.length, 'link')}`, acct)
    },

    forwardSelection: () => {
      const sel = get().selection
      const list = picked()
      if (!sel || !source(sel.scope).can.forward) return
      if (list.length === 1 && canForward(list[0])) get().copyForward(list[0])
    },

    exportSelection: (format: 'text' | 'json') =>
      busy('Exporting', async () => {
        const sel = get().selection
        if (!sel) return
        const ext = format === 'json' ? 'json' : 'txt'
        const src = source(sel.scope)
        if ((sel.all || sel.authors.size) && src.can.pages) {
          const { blob, count, omitted } = await exportAll(sel, format)
          if (count) sharing(acct).saveBlob(fileName(sel.scope, ext), blob)
          d.toast(exportedText(count, omitted))
          return
        }
        const selected = picked()
        const list = selected.filter(exportable)
        const omitted = list.length !== selected.length
        if (!list.length) {
          d.toast(exportedText(0, omitted))
          return
        }
        const text =
          format === 'json'
            ? JSON.stringify({
                version: EXPORT_VERSION,
                scope: sel.scope,
                exported_at: Math.floor(acct.time.now() / 1000),
                messages: list.map(exported),
              })
            : plainText(list, stamp, src.handles)
        sharing(acct).saveFile(fileName(src.can.pages ? sel.scope : 'p2p', ext), text, mime(format))
        d.toast(exportedText(list.length, omitted))
      }),

    cancelBulkJob: async (scope: string) => {
      const job = get().bulkJobs[scope]
      if (!job || job.status !== 'running') return
      try {
        noteJob(await live(api.call(ops.cancel_job, { path: { id: job.id } })))
      } catch (e) {
        d.fail(e)
      }
    },
  }

  const loadJobs = async () => {
    const at = sessionMark()
    const load = ownLoad(set, 'bulk_jobs')
    try {
      const jobs = await live(api.call(ops.list_jobs, {}))
      const running = jobs.filter(j => j.status === 'running')
      set({ bulkJobs: Object.fromEntries(running.map(j => [j.scope, j])) })
      load.came()
    } catch (e) {
      // The jobs stay as they were, and the bar of a running delete says so.
      if (at !== sessionMark()) return
      background('loading bulk jobs failed')(e)
      load.refused(e)
    }
  }

  const onEvent = (ev: WsEvent): boolean => {
    if (ev.type !== 'bulk_delete_progress') return false
    if (ev.username === get().me?.username) noteJob(ev.job)
    return true
  }

  return { actions, onEvent, loadJobs }
}
