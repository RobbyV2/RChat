import { keepsPhotoDetails } from './photo_details'
import { background } from './api_errors'
import { ownLoad } from './own_loads'
import type { AccountSession } from './client/session'
// The store's hosted scheduled messages: the list the instance keeps for this account, its
// actions and the `scheduled_updated` and `scheduled_removed` events, kept apart from store.ts.

import { altToSend } from './alt_text'
import type { PollReq } from './api'
import { uploadPlace } from './attachments'
import { limitsOf, tooLargeText } from './instance_limits'
import { pollDraftKey, pollTargetSwitches, pollStop, type PollTarget } from './polls_store'
import { hostedSchedule, hostedTarget } from './hosted_schedule'
import { wireEmbed } from './rich_embeds'
import type { Cancel } from './clock'
import {
  applyHosted,
  BLOCKED,
  fromHosted,
  hostedKey,
  type ScheduledItem,
  type ScheduledLabel,
  whenText,
} from './scheduled'
import type { RChatState } from './store_types'
import type { RichEmbed, ScheduledPage, WsEvent } from './types'
import { ops } from './api/gen'

type SetState = (partial: Partial<RChatState> | ((s: RChatState) => Partial<RChatState>)) => void

export interface ScheduledDeps {
  acct: AccountSession
  set: SetState
  get: () => RChatState
  toast: (text: string, name?: string) => void
  errorText: (e: unknown) => string
}

export interface HostedScheduled {
  items: Record<string, ScheduledItem>
  // The pages loaded, by scope ('' for the whole account): the cursor of the next one, null at
  // the end.
  pages: Record<string, string | null>
  // Waiting and failed across the account; null until loaded.
  counts: { waiting: number; failed: number } | null
}

export const scheduledInitial = () => ({
  scheduled: { items: {}, pages: {}, counts: null } as HostedScheduled,
})

export { hostedTarget }

const idOf = (key: string) => Number(key.slice(2))

// The place a hosted draft key names in this store, for a toast.
const placeName = (s: RChatState, label: ScheduledLabel | null) => {
  if (!label) return undefined
  if (label.person) return label.person
  return label.channel ? `#${label.channel}` : undefined
}

export const scheduledSlice = (d: ScheduledDeps) => {
  const { acct, set, get } = d
  const api = acct.api
  const { live, sessionMark, inSession } = acct.lifetime
  const toasted = new Set<string>()
  let recount: Cancel | null = null

  const mine = (username: string) => get().me?.username === username
  const patch = (fn: (s: HostedScheduled) => HostedScheduled) =>
    set(s => ({ scheduled: fn(s.scheduled) }))

  const take = (page: ScheduledPage, scope: string) =>
    patch(s => ({
      items: {
        ...s.items,
        ...Object.fromEntries(page.items.map(r => [hostedKey(r.id), fromHosted(r)])),
      },
      pages: { ...s.pages, [scope]: page.next },
      counts: scope === '' ? { waiting: page.waiting, failed: page.failed } : s.counts,
    }))

  const loadSummary = async () => {
    const at = sessionMark()
    const load = ownLoad(set, 'scheduled_counts')
    try {
      const page = await live(api.listScheduled({ limit: 1 }))
      if (at !== sessionMark()) return
      patch(s => ({ ...s, counts: { waiting: page.waiting, failed: page.failed } }))
      load.came()
    } catch (e) {
      // The counts stay unknown, and the scheduled messages dialog says so.
      if (at !== sessionMark()) return
      background('loading scheduled counts failed')(e)
      load.refused(e)
    }
  }

  // A recount asked for in one session never runs in the next.
  const recountSoon = () => {
    if (recount) return
    const load = inSession(() => void loadSummary())
    recount = acct.time.after(250, () => {
      recount = null
      load()
    })
  }

  // Uploads the file being attached, for the place it will be posted in, and answers the
  // fields that carry it.
  const uploaded = async (pending: NonNullable<RChatState['pending'][string]>) => {
    const max = limitsOf(get().instance).upload_bytes
    if (pending.file.size > max) throw new Error(tooLargeText(max))
    const place = uploadPlace(pending.scope, root => {
      const panel = get().panel
      return panel?.kind === 'thread' && panel.root.id === root ? panel.root.channel_id : null
    })
    const keep = keepsPhotoDetails(acct.conn, get().me?.username)
    const file = await api.uploadMedia(pending.file, place, { keep })
    const media_alt = altToSend(pending.alt)
    return {
      media_id: file.id,
      media_spoiler: pending.spoiler,
      ...(media_alt ? { media_alt } : {}),
    }
  }

  const run = async (call: () => Promise<unknown>): Promise<string | null> => {
    try {
      await live(call())
      return null
    } catch (e) {
      return d.errorText(e)
    }
  }

  const actions = {
    // The scope's first page, or the next one with `more`.
    loadScheduled: async (scope = '', more = false) => {
      const at = sessionMark()
      const pages = get().scheduled.pages
      if (more ? !pages[scope] : scope in pages) return
      const load = ownLoad(set, `scheduled:${scope}`)
      try {
        const page = await live(
          api.listScheduled({ scope: scope || undefined, after: more ? pages[scope] : null })
        )
        if (at !== sessionMark()) return
        take(page, scope)
        load.came()
      } catch (e) {
        background('loading scheduled messages failed')(e)
        if (at === sessionMark()) load.refused(e)
      }
    },
    loadScheduledCounts: () => loadSummary(),
    // Schedules the draft at `key` as written (through `shape`), at `at` (ms): the draft and the
    // reply bar clear.
    scheduleDraft: async (
      key: string,
      at: number,
      shape: (text: string) => string = t => t,
      embeds: readonly RichEmbed[] = [],
      current?: () => boolean
    ): Promise<string | null> => {
      const s = get()
      const { place, stop } = hostedSchedule(s, key)
      if (!place) return stop
      if (current && !current()) return BLOCKED.changed
      const raw = s.drafts[key] ?? ''
      const content = shape(raw)
      const reply = s.replying[key]
      const pending = s.pending[key]
      if (pending?.mode === 'p2p') return 'Not available here'
      try {
        const session = sessionMark()
        const media = pending ? await live(uploaded(pending)) : {}
        if (session !== sessionMark()) return 'This account has changed.'
        const refusal = hostedSchedule(get(), key).stop
        if (refusal) return refusal
        if (current && !current()) return BLOCKED.changed
        const row = await live(
          api.call(ops.create_scheduled, {
            body: {
              ...place,
              content,
              ...media,
              ...(embeds.length ? { embeds: embeds.map(wireEmbed) } : {}),
              reply_to: reply?.message.id,
              mention_reply: reply ? reply.mention : undefined,
              at: Math.ceil(at / 1000),
            },
          })
        )
        if (session !== sessionMark()) return 'This account has changed.'
        patch(h => ({ ...h, items: { ...h.items, [hostedKey(row.id)]: fromHosted(row) } }))
        if (pending && get().pending[key] === pending)
          set(st => {
            const { [key]: _sent, ...rest } = st.pending
            return { pending: rest }
          })
        if ((get().drafts[key] ?? '') === raw) get().setDraft(key, '')
        if (get().replying[key] === reply) get().cancelReply(key)
        d.toast(`Scheduled for ${whenText(at, acct.time.now())}`)
        return null
      } catch (e) {
        return d.errorText(e)
      }
    },
    // Schedules a poll for `at` (ms) in `target`.
    schedulePoll: async (target: PollTarget, poll: PollReq, at: number): Promise<string | null> => {
      const stopped = pollStop(pollTargetSwitches(get(), target))
      if (stopped) return stopped
      const { place, stop } = hostedSchedule(get(), pollDraftKey(target))
      if (!place) return stop
      const session = sessionMark()
      return run(async () => {
        const row = await api.call(ops.create_scheduled, {
          body: {
            ...place,
            content: '',
            poll,
            at: Math.ceil(at / 1000),
          },
        })
        if (session !== sessionMark()) return
        patch(h => ({ ...h, items: { ...h.items, [hostedKey(row.id)]: fromHosted(row) } }))
        d.toast(`Scheduled for ${whenText(at, acct.time.now())}`)
      })
    },
    editScheduled: (key: string, content: string) =>
      run(async () => {
        const row = await api.call(ops.update_scheduled, {
          path: { id: idOf(key) },
          body: { content },
        })
        patch(h => ({ ...h, items: { ...h.items, [key]: keepLabel(h.items[key], row) } }))
      }),
    removeScheduledReply: (key: string) =>
      run(async () => {
        const row = await api.call(ops.update_scheduled, {
          path: { id: idOf(key) },
          body: { remove_reply: true },
        })
        patch(h => ({ ...h, items: { ...h.items, [key]: keepLabel(h.items[key], row) } }))
      }),
    rescheduleScheduled: (key: string, at: number) =>
      run(async () => {
        const row = await api.call(ops.update_scheduled, {
          path: { id: idOf(key) },
          body: { at: Math.ceil(at / 1000) },
        })
        patch(h => ({ ...h, items: { ...h.items, [key]: keepLabel(h.items[key], row) } }))
      }),
    resumeScheduled: (key: string) =>
      run(async () => {
        const row = await api.call(ops.update_scheduled, {
          path: { id: idOf(key) },
          body: { resume: true },
        })
        patch(h => ({ ...h, items: { ...h.items, [key]: keepLabel(h.items[key], row) } }))
        recountSoon()
      }),
    sendScheduledNow: (key: string) =>
      run(async () => {
        await api.call(ops.send_scheduled_now, { path: { id: idOf(key) } })
        dropItem(key)
      }),
    deleteScheduled: (key: string) =>
      run(async () => {
        await api.call(ops.delete_scheduled, { path: { id: idOf(key) } })
        dropItem(key)
      }),
  }

  const keepLabel = (was: ScheduledItem | undefined, row: Parameters<typeof fromHosted>[0]) => {
    const item = fromHosted(row)
    return { ...item, label: item.label ?? was?.label ?? null }
  }

  const dropItem = (key: string) =>
    patch(h => {
      if (!(key in h.items)) return h
      const { [key]: _gone, ...items } = h.items
      return { ...h, items }
    })

  const onEvent = (ev: WsEvent): boolean => {
    if (ev.type !== 'scheduled_updated' && ev.type !== 'scheduled_removed') return false
    if (!mine(ev.username)) return true
    const before = get().scheduled.items
    const items = applyHosted(before, ev)
    patch(h => ({ ...h, items }))
    if (ev.type === 'scheduled_updated' && ev.scheduled.status === 'failed') {
      const key = hostedKey(ev.scheduled.id)
      const stamp = `${key}:${ev.scheduled.updated_at}`
      if (before[key]?.state !== 'failed' && !toasted.has(stamp)) {
        toasted.add(stamp)
        d.toast("Couldn't send a scheduled message", placeName(get(), items[key]?.label ?? null))
      }
    }
    recountSoon()
    return true
  }

  // After a resync: the counts again, and each place's page when it is next shown.
  const reload = () => {
    patch(h => ({ ...h, pages: {} }))
    void loadSummary()
  }

  // The recount the ended session asked for is never sent.
  const forget = () => {
    recount?.()
    recount = null
    toasted.clear()
  }

  return { actions, onEvent, loadSummary, reload, forget }
}
