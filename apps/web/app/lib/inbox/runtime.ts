import { deliverInboxHook, inboxHookOrigin } from '../api/public'
import { randomHex } from '../bytes'
import type { AccountSession } from '../client/session'
import type { Cancel } from '../clock'
import {
  DEFAULT_VIEW,
  INSTANCE_INBOX,
  hostedEntryKey,
  peerEntryKey,
  peerInboxId,
  type InboxAdapter,
  type InboxEntry,
} from '../inbox'
import { localOrigins } from '../instances'
import { inboxActionOf, invokeInboxAction } from '../plugins/inbox'
import type { Secret } from '../secret'
import type { InboxItem } from '../types'
import { classify, compile, type Letter } from './mailbox'
import {
  defaults,
  inboxPreferences,
  isolatedFolder,
  policy,
  putRule,
  samePolicy,
  sameRule,
  sameRules,
  withMark,
  type Mark,
  type Order,
  type Preferences,
  type Rule,
} from './prefs'
import { isJob, LIMITS } from './program'
import { createQueue, proposal, sameScope, type ArrivalStamp, type Job } from './queue'

interface Arrival {
  adapter: InboxAdapter
  keys: Map<string, ArrivalStamp>
}

type Settings = { owner: string | null; prefs: Preferences; error: boolean }
const initial = (): Settings => ({ owner: null, prefs: defaults(), error: false })
const BATCH_MS = 600
const PAGES_PER_MINUTE = 20

// Each account owns a single processor regardless of how many panels or previews are open.
// Only live, addressed event IDs enter it. Loading history never supplies work.
export function createMailbox(account: AccountSession) {
  const { conn, store, inbox, time, lifetime } = account
  const settingsListeners = new Set<() => void>()
  const arrivalListeners = new Set<(id: string) => void>()
  let settings = initial()
  let compiled = compile([])
  let enabled = false
  let origin = conn.origin
  let mark = lifetime.sessionMark()
  let disposed = false
  let revision = 0
  let timer: Cancel | null = null
  const arrivals = new Map<InboxAdapter, Arrival>()
  const pages: number[] = []
  const username = () => {
    const s = store.getState()
    return !s.guest && s.me ? s.me.username : null
  }
  const current = () =>
    !disposed &&
    !mark.aborted &&
    mark === lifetime.sessionMark() &&
    conn.origin === origin &&
    !!settings.owner &&
    username() === settings.owner
  const live = (at: number, a: InboxAdapter) =>
    current() &&
    enabled &&
    at === revision &&
    !store.getState().streamer &&
    inbox.adapterOf(a.id) === a

  const page = async (a: InboxAdapter, keys: Set<string>, at: number) => {
    if (!live(at, a)) return []
    const { entries } = await a.load(DEFAULT_VIEW, null, 'automation')
    if (!live(at, a)) return []
    const wanted = entries.filter(e => e.adapter === a.id && keys.has(e.key) && e.unread)
    if (!wanted.length) return []
    await a.prepare?.(wanted)
    if (!live(at, a)) return []
    return classify(
      entries,
      settings.prefs,
      e => e.adapter === a.id && a.canPreview?.(e) === true,
      compiled
    ).filter(letter => keys.has(letter.entry.key) && letter.entry.unread && letter.facts !== null)
  }

  // Re-resolve the action and current permissions from the same source after all awaits.
  // These capabilities never appear in rule text, a saved setting or the public queue snapshot.
  const proposals = (a: InboxAdapter, letter: Letter) => {
    const e = letter.entry
    if (!e.unread || !letter.effects.length || !a.canPreview?.(e)) return []
    const source = a.origin?.(e)
    if (!source) return []
    return letter.effects.flatMap(effect => {
      const plugin =
        effect.action.kind === 'plugin' ? inboxActionOf(account, effect.action.value) : null
      const job = proposal(
        e,
        effect,
        source.identity,
        source.post?.protection ?? null,
        plugin,
        source.label
      )
      return job ? [{ job, source }] : []
    })
  }

  const resolve = async (job: Job, signal: AbortSignal) => {
    const at = revision
    const a = inbox.adapterOf(job.adapter)
    if (!a || signal.aborted) return null
    const [letter] = await page(a, new Set([job.key]), at)
    if (!letter || signal.aborted || !live(at, a)) return null
    const match = () =>
      proposals(a, letter).find(
        p =>
          job.key === p.job.key &&
          job.message === p.job.message &&
          job.edit === p.job.edit &&
          sameScope(job, p.job)
      )?.source
    const source = match()
    if (!source || (source.verify && !(await source.verify()))) return null
    if (signal.aborted || !live(at, a)) return null
    return { adapter: a, entry: letter.entry, source: match(), at }
  }

  const hookOrigin = (url: Secret) => inboxHookOrigin(url, localOrigins(conn))
  const queue = createQueue(time, {
    origin: hookOrigin,
    async deliver(job, url, signal, authorized) {
      const found = await resolve(job, signal)
      if (!found?.source || !latest() || !authorized() || !live(found.at, found.adapter))
        return 'skipped'
      const { action, plugin } = job
      if (action.kind === 'send' && found.source.post) {
        await found.source.post.send(
          action.value,
          signal,
          () =>
            authorized() &&
            live(found.at, found.adapter) &&
            !!found.adapter.canPreview?.(found.entry) &&
            latest()
        )
        return 'sent'
      }
      if (action.kind === 'webhook' && url)
        return (await deliverInboxHook(url, localOrigins(conn), signal)) ? 'sent' : 'failed'
      if (action.kind === 'plugin' && plugin)
        return (await invokeInboxAction(account, plugin, signal)) ? 'sent' : 'failed'
      return 'skipped'
    },
  })

  const changed = () => {
    for (const listener of [...settingsListeners]) listener()
  }
  const reset = (sessionEnded = false) => {
    ++revision
    timer?.()
    timer = null
    arrivals.clear()
    if (sessionEnded) pages.length = 0
    queue.reset(sessionEnded)
  }
  let access: (() => void)[] = []
  const observeAccess = () => {
    for (const off of access) off()
    access =
      enabled && !disposed
        ? inbox
            .inboxAdapters()
            .flatMap(a => (a.subscribeAccess ? [a.subscribeAccess(() => reset())] : []))
        : []
  }
  const install = (next: Settings) => {
    const previous = settings.prefs
    const rulesChanged = !sameRules(previous.rules, next.prefs.rules)
    // Moving to spam or trash must immediately stop a pending or already authorized action, including
    // an approval in another tab. Stars and ordinary filing leave reviews alone.
    const quarantined = new Set(
      previous.marks.filter(m => isolatedFolder(m.folder)).map(m => m.key)
    )
    if (
      rulesChanged ||
      previous.antispam !== next.prefs.antispam ||
      next.prefs.marks.some(m => isolatedFolder(m.folder) && !quarantined.has(m.key))
    )
      reset()
    settings = Object.freeze({ ...next, prefs: policy(next.prefs) })
    if (rulesChanged) {
      compiled = compile(settings.prefs.rules)
      enabled = compiled.some(r => r.program.actions.some(isJob))
      observeAccess()
    }
    changed()
  }
  const read = () => {
    const owner = username()
    install({
      owner,
      prefs: owner ? inboxPreferences.read(conn, origin, owner) : defaults(),
      error: false,
    })
  }
  const invalidate = () => {
    reset(true)
    install(initial())
  }
  const sync = () => {
    if (disposed || lifetime.sessionMark().aborted) return
    if (settings.owner === username() && mark === lifetime.sessionMark() && origin === conn.origin)
      return
    mark.removeEventListener('abort', invalidate)
    reset(true)
    origin = conn.origin
    mark = lifetime.sessionMark()
    mark.addEventListener('abort', invalidate, { once: true })
    read()
  }
  mark.addEventListener('abort', invalidate, { once: true })
  read()
  // Storage events can arrive after an approval or a save. Never send or overwrite a
  // policy that has since changed in another tab. Refresh the local snapshot instead.
  function latest(showError = false): boolean {
    if (!current() || !settings.owner || store.getState().streamer) return false
    const saved = inboxPreferences.read(conn, origin, settings.owner)
    if (samePolicy(saved, settings.prefs)) return true
    install({ owner: settings.owner, prefs: saved, error: showError })
    return false
  }
  const save = (update: ((prefs: Preferences) => Preferences) | null) => {
    if (!latest(true) || !settings.owner) return false
    try {
      const next = update ? update(settings.prefs) : defaults()
      const written = !update
        ? inboxPreferences.clear(conn, origin, settings.owner)
        : inboxPreferences.write(conn, next, origin, settings.owner)
      if (written) {
        if (!update) reset()
        install({ owner: settings.owner, prefs: next, error: false })
        return true
      }
    } catch {
      // Keep the last usable settings, including when storage is full.
    }
    settings = Object.freeze({ ...settings, error: true })
    changed()
    return false
  }

  const offOwner = store.subscribe((s, prev) => {
    sync()
    if (!enabled) return
    if (
      s.streamer !== prev.streamer ||
      s.settings.p2p !== prev.settings.p2p ||
      s.blocked !== prev.blocked ||
      s.dmTimers !== prev.dmTimers ||
      s.notifyPrefs !== prev.notifyPrefs
    )
      reset()
  })
  const offAdapters = inbox.subscribeAdapters(() => {
    reset()
    observeAccess()
  })
  const offLock = account.deliveryLock.subscribe(() => {
    if (!account.deliveryLock.holds(conn.origin, username())) reset()
  })
  const offViewing = account.viewing.useViewing.subscribe((s, prev) => {
    if (s.revision !== prev.revision) reset()
  })
  const onStorage = (e: StorageEvent) => {
    if (!current() || !settings.owner) return
    if (!e.key || e.key === inboxPreferences.key(conn, origin, settings.owner)) read()
  }
  const browser =
    typeof window !== 'undefined' && typeof window.addEventListener === 'function' ? window : null
  browser?.addEventListener('storage', onStorage)
  browser?.addEventListener('pageshow', queue.expire)
  browser?.addEventListener('focus', queue.expire)

  async function process({ adapter, keys }: Arrival, at: number) {
    if (!live(at, adapter)) return
    const now = time.elapsed()
    while (pages.length && now - pages[0] >= 60_000) pages.shift()
    if (pages.length >= PAGES_PER_MINUTE) return queue.missed()
    pages.push(now)
    try {
      const letters = await page(adapter, new Set(keys.keys()), at)
      if (!live(at, adapter)) return
      for (const letter of letters) {
        const stamp = keys.get(letter.entry.key)
        if (!stamp || !live(at, adapter)) continue
        const actions = proposals(adapter, letter)
        if (actions.length < letter.effects.length) queue.missed()
        for (const { job } of actions) queue.offer(job, stamp)
      }
    } catch {
      if (live(at, adapter)) queue.missed()
    }
  }

  const arrive = (id: string, key: string) => {
    for (const listener of [...arrivalListeners]) listener(id)
    if (!enabled || !current() || store.getState().streamer) return
    const adapter = inbox.adapterOf(id)
    if (!adapter?.origin) return
    const at = revision
    const stamp = queue.stamp()
    const collect = () => {
      if (!live(at, adapter)) return
      const pending = arrivals.get(adapter) ?? { adapter, keys: new Map<string, ArrivalStamp>() }
      if (pending.keys.has(key)) return
      if (pending.keys.size >= LIMITS.pending) return queue.missed()
      pending.keys.set(key, stamp)
      arrivals.set(adapter, pending)
      timer ??= time.after(BATCH_MS, () => {
        timer = null
        const batches = [...arrivals.values()]
        arrivals.clear()
        for (const batch of batches) void process(batch, at)
      })
    }
    if (id === INSTANCE_INBOX) account.deliveryLock.whenHolder(origin, settings.owner, collect)
    else collect()
  }

  return {
    get: () => settings,
    subscribe(listener: () => void) {
      settingsListeners.add(listener)
      return () => {
        settingsListeners.delete(listener)
      }
    },
    onArrival(listener: (id: string) => void) {
      arrivalListeners.add(listener)
      return () => {
        arrivalListeners.delete(listener)
      }
    },
    hosted(source: InboxItem['source'], id: number) {
      arrive(INSTANCE_INBOX, hostedEntryKey(INSTANCE_INBOX, source, id))
    },
    peer(local: string, id: string) {
      const adapter = peerInboxId(local)
      arrive(adapter, peerEntryKey(adapter, id))
    },
    removeIdentity(username: string, local: string) {
      // Data removal is independent of editing privileges, including in streamer mode.
      const active = username === settings.owner && current()
      if (active) reset()
      const prefix = peerInboxId(local) + ':'
      const prefs = inboxPreferences.read(conn, conn.origin, username)
      const marks = prefs.marks.filter(m => !m.key.startsWith(prefix))
      if (marks.length === prefs.marks.length) return
      const next = { ...prefs, marks }
      let written = false
      try {
        written = inboxPreferences.write(conn, next, conn.origin, username)
      } catch {
        // Storage failures cannot interrupt removal of the identity or its search index.
      }
      if (active) install({ owner: username, prefs: next, error: !written })
    },
    clearLocal: () => save(null),
    setOrder: (order: Order) => save(p => ({ ...p, order })),
    setAntispam: (antispam: boolean) => save(p => ({ ...p, antispam })),
    setRules: (rules: Rule[]) => save(p => ({ ...p, rules })),
    saveRule: (rule: Rule, initial: Rule) =>
      save(p => {
        const old = p.rules.find(r => r.id === initial.id)
        if (rule.id !== initial.id || (initial.id && !sameRule(old, initial)))
          throw new Error('This inbox rule changed')
        return { ...p, rules: putRule(p.rules, { ...rule, id: rule.id || randomHex(16) }) }
      }),
    mark(target: InboxEntry | InboxEntry[], change: Partial<Omit<Mark, 'key'>>) {
      const entries = Array.isArray(target) ? target : [target]
      if (
        !entries.length ||
        entries.length > LIMITS.selection ||
        !entries.every(e => {
          const source = inbox.adapterOf(e.adapter)
          return source?.canList?.(e) !== false && source?.canPreview?.(e) === true
        })
      )
        return false
      return save(p =>
        withMark(
          p,
          entries.map(e => e.key),
          change
        )
      )
    },
    queue: {
      get: queue.get,
      subscribe: queue.subscribe,
      approve: queue.approve,
      canGrant: queue.canGrant,
      retryAt: queue.retryAt,
      remaining: queue.remaining,
      dismiss: queue.dismiss,
      revoke: queue.revoke,
      clearActivity: queue.clearActivity,
      clear: () => reset(),
      hookOrigin,
      async open(id: number) {
        const job = queue.get().pending.find(j => j.id === id)
        if (!job || !queue.valid(job)) return false
        try {
          const found = await resolve(job, mark)
          if (
            !found?.source ||
            !queue.valid(job) ||
            !queue.get().pending.includes(job) ||
            !live(found.at, found.adapter)
          )
            return false
          await found.adapter.open(found.entry)
          return true
        } catch {
          return false
        }
      },
    },
    dispose() {
      disposed = true
      offOwner()
      offLock()
      offAdapters()
      observeAccess()
      offViewing()
      browser?.removeEventListener('storage', onStorage)
      browser?.removeEventListener('pageshow', queue.expire)
      browser?.removeEventListener('focus', queue.expire)
      mark.removeEventListener('abort', invalidate)
      reset(true)
      settingsListeners.clear()
      arrivalListeners.clear()
    },
  }
}
export type Mailbox = ReturnType<typeof createMailbox>
