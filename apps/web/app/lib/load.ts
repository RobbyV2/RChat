import { refusalOf, type Refusal } from './api_errors'
import type { Cancel, Time } from './clock'
import { deadlineList } from './deadline_list'
import { appendUnique, type Key } from './lists'
import type { Live } from './place/live'

// What a screen knows about something it loads: still loading, here, here and empty, refused, or
// waiting on a connection. Only the sources below make a `Load`, and only the `Loaded` component
// reads the value of one, so a screen that shows loaded data also shows every other state.

const minted: unique symbol = Symbol('load')
type Minted = typeof minted

// Why a load is waiting: this device is offline, its connection is coming back, or nobody who
// holds the data is online (a P2P room or DM).
export type Waiting = 'offline' | 'reconnecting' | 'no_peer'

// How long a load may take before its screen says so.
export const LOAD_DEADLINE_MS = 10_000

type State<T> =
  | { status: 'loading'; overdueAt: number }
  | { status: 'ready'; value: T; stale: Refusal | null; retryAt?: number | null }
  | { status: 'empty' }
  | { status: 'failed'; refusal: Refusal; retryAt: number | null }
  | { status: 'waiting'; why: Waiting }

export type LoadStatus = State<unknown>['status']

const states = new WeakMap<object, State<unknown>>()

export class Load<T> {
  constructor(
    by: Minted,
    state: State<T>,
    // Asks again; null where nothing can be asked (a value a store holds).
    readonly retry: (() => void) | null
  ) {
    if (by !== minted) throw new TypeError('loads come from the load sources')
    states.set(this, state)
  }

  get status(): LoadStatus {
    return read(this).status
  }

  // The same load with its value mapped; the other states pass through.
  map<U>(to: (value: T) => U): Load<U> {
    const s = read(this)
    return s.status === 'ready'
      ? new Load<U>(minted, { ...s, value: to(s.value) }, this.retry)
      : new Load<U>(minted, s, this.retry)
  }
}

// What a `Load` holds, for the component that draws it.
export type LoadView<T> = State<T>

export type LoadReader = <T>(load: Load<T>) => LoadView<T>

const read: LoadReader = <T>(load: Load<T>) => states.get(load) as State<T>

let claimed = false

// The reader of loads, handed out once: to the component that draws them. A second caller in a
// built app is an error.
export const claimLoadReader = (): LoadReader => {
  if (claimed && process.env.NODE_ENV === 'production')
    throw new Error('loads are read by one component')
  claimed = true
  return read
}

// What a source may say a load is.
export interface LoadMaker<T> {
  loading(): Load<T>
  ready(value: T): Load<T>
  empty(): Load<T>
  failed(error: unknown): Load<T>
  waiting(why: Waiting): Load<T>
}

export interface LoadSource<T> extends Live<Load<T>> {
  retry(): void
  // Asks again and keeps what is on screen meanwhile. A refusal then sits beside the kept value.
  refresh(): void
  // Edits supersede an older refresh. Expiry and cursor updates keep it running.
  change(to: (value: T) => T, policy?: 'keep-refresh'): void
}

export interface RequestOptions<T> {
  // Whether what came back counts as nothing to show.
  empty?: (value: T) => boolean
  deadlineMs?: number
  // How long to wait before asking, for what a person is still typing.
  delayMs?: number
  // Asks again this often while watched, keeping the value on screen.
  everyMs?: number
}

const retryDeadline = (time: Time, refusal: Refusal) =>
  refusal.retryAfter === null
    ? null
    : Math.min(Number.MAX_SAFE_INTEGER, time.elapsed() + refusal.retryAfter * 1000)

const MAX_TIMEOUT = 2 ** 31 - 1

// A caller that fails before returning its promise still takes the normal refusal path.
function request<T>(work: () => Promise<T>): Promise<T> {
  try {
    return work()
  } catch (error) {
    return Promise.reject(error)
  }
}

// A value that one request fetches. The request starts when the load is first watched and is
// stopped when nobody watches it; a value that arrived is kept. `retry` asks again, after the
// wait a refusal asked for when it gave one.
export function fromRequest<T>(
  time: Time,
  run: (signal: AbortSignal) => Promise<T>,
  { empty, deadlineMs = LOAD_DEADLINE_MS, delayMs = 0, everyMs }: RequestOptions<T> = {}
): LoadSource<T> {
  const listeners = new Set<() => void>()
  let abort: AbortController | null = null
  let wake: Cancel | null = null
  let notBefore: number | null = null
  let poll: Cancel | null = null
  let turn = 0
  let running = false
  let held: { value: T } | null = null
  const loading = (): State<T> => ({
    status: 'loading',
    overdueAt: time.elapsed() + delayMs + deadlineMs,
  })
  const set = (state: State<T>) => {
    current = new Load<T>(minted, state, retry)
    for (const l of [...listeners]) l()
  }
  const arrived = (value: T) => {
    held = { value }
    set(empty?.(value) ? { status: 'empty' } : { status: 'ready', value, stale: null })
  }
  const halt = () => {
    turn++
    running = false
    abort?.abort()
    abort = null
    wake?.()
    wake = null
  }
  const ask = (keep: boolean) => {
    const id = turn
    notBefore = null
    const mine = (abort = new AbortController())
    request(() => run(mine.signal)).then(
      value => {
        if (id !== turn) return
        running = false
        arrived(value)
      },
      (error: unknown) => {
        if (id !== turn) return
        running = false
        const refusal = refusalOf(error)
        const retryAt = retryDeadline(time, refusal)
        notBefore = retryAt
        if (keep && held && !empty?.(held.value))
          return set({ status: 'ready', value: held.value, stale: refusal, retryAt })
        set({ status: 'failed', refusal, retryAt })
      }
    )
  }
  const start = (quiet = false) => {
    halt()
    const id = turn
    running = true
    if (quiet) current = new Load<T>(minted, loading(), retry)
    else set(loading())
    if (id !== turn) return
    if (delayMs <= 0) return ask(false)
    wake = time.after(delayMs, () => {
      wake = null
      if (id === turn) ask(false)
    })
  }
  // Retrying, polling, returning to a tab and subscribing again share a single wake-up.
  // A long server wait cannot overflow the browser's signed 32-bit timer.
  function waiting() {
    if (notBefore === null || notBefore <= time.elapsed()) return false
    wake ??= time.after(Math.min(notBefore - time.elapsed(), MAX_TIMEOUT), () => {
      wake = null
      retry()
    })
    return true
  }
  function retry(): void {
    if (!listeners.size || waiting()) return
    const s = read(current)
    if (s.status === 'ready' && s.stale) return refresh()
    start()
  }
  const settled = () => current.status === 'ready' || current.status === 'empty'
  const refresh = (): void => {
    if (listeners.size === 0) {
      if (settled()) current = new Load<T>(minted, loading(), retry)
      return
    }
    if (waiting()) return
    if (!settled() || !held) return start()
    halt()
    const id = turn
    running = true
    const s = read(current)
    if (s.status === 'ready' && s.stale) set({ status: 'ready', value: s.value, stale: null })
    if (id === turn) ask(true)
  }
  let current = new Load<T>(minted, loading(), retry)
  return {
    get: () => current,
    subscribe: changed => {
      listeners.add(changed)
      if (listeners.size === 1) {
        if (!running && !settled() && !waiting()) start(true)
        if (everyMs !== undefined && everyMs > 0)
          poll = time.every(everyMs, () => {
            if (!running) refresh()
          })
      }
      return () => {
        listeners.delete(changed)
        if (listeners.size > 0) return
        halt()
        poll?.()
        poll = null
      }
    },
    retry,
    refresh,
    change: (to, policy) => {
      if (!settled() || !held) return
      if (running && policy !== 'keep-refresh') halt()
      arrived(to(held.value))
    },
  }
}

export interface Page<T> {
  items: T[]
  next: string | null
}

// A list that arrives a page at a time.
export interface Pages<T> {
  items: T[]
  // Asks for the next page. Null when there is none, or while one is on its way.
  more: (() => void) | null
  loadingMore: boolean
  // Why the next page did not come; `more` asks for it again.
  refusal: Refusal | null
  retryAt?: number | null
  // An empty or duplicate page should not cause a visible sentinel to fetch forever.
  manual?: boolean
}

export interface PagesOptions<T = unknown> {
  expiresAt?: (item: T) => number | null | undefined
  deadlineMs?: number
  delayMs?: number
  // False where a list with no rows still draws (a form that adds the first one).
  showEmpty?: boolean
}

export interface PagesSource<T> extends Live<Load<Pages<T>>> {
  retry(): void
  refresh(): void
  // Replaces the rows that are here with what the person just made of them.
  change(to: (items: T[]) => T[]): void
}

// A list one request per page fetches. The first page is the load; later pages join the value,
// and a page that is refused leaves the rows in place with the refusal beside them.
export function fromPages<T>(
  time: Time,
  run: (cursor: string | null, signal: AbortSignal) => Promise<Page<T>>,
  keyOf: (item: T) => Key,
  { showEmpty = true, expiresAt, ...options }: PagesOptions<T> = {}
): PagesSource<T> {
  // Apply the deadline to the accumulated rows, including the pages kept during refresh.
  const deadlines = expiresAt ? deadlineList(time, () => first.change(prune, 'keep-refresh')) : null
  const keep = (items: T[]) =>
    deadlines && expiresAt ? deadlines.scan(live => items.filter(i => live(expiresAt(i)))) : items
  function prune(pages: Pages<T>): Pages<T> {
    return { ...pages, items: keep(pages.items) }
  }
  let readers = 0
  let replacing: AbortSignal | null = null
  let pending: { controller: AbortController; cursor: string } | null = null

  // Each callback belongs to exactly one page. A repeated click or a late intersection
  // from the previous page cannot start a second request or append to a new search.
  function view(
    items: T[],
    next: string | null,
    {
      loadingMore = false,
      refusal = null,
      manual = false,
    }: {
      loadingMore?: boolean
      refusal?: Refusal | null
      manual?: boolean
    } = {}
  ): Pages<T> {
    const retryAt = refusal && retryDeadline(time, refusal)
    const more = () => {
      if (next === null || !readers || pending || (replacing && !replacing.aborted)) return
      const current = read(first.get())
      if (current.status !== 'ready' || current.value.more !== more) return
      if (retryAt !== null && retryAt > time.elapsed()) return
      askMore(next)
    }
    return {
      items: keep(items),
      more: next === null || loadingMore ? null : more,
      loadingMore,
      refusal,
      retryAt,
      manual,
    }
  }

  const stopMore = () => {
    if (!pending) return
    const { controller, cursor } = pending
    pending = null
    controller.abort()
    // A kept result can be watched again. Restore its cursor before anyone reuses it.
    first.change(v => view(v.items, cursor), 'keep-refresh')
  }
  const first = fromRequest<Pages<T>>(
    time,
    async signal => {
      replacing = signal
      stopMore()
      try {
        const page = await run(null, signal)
        signal.throwIfAborted()
        return view(page.items, page.next, { manual: page.items.length === 0 })
      } finally {
        if (replacing === signal) replacing = null
      }
    },
    {
      ...options,
      empty: pages =>
        showEmpty && pages.items.length === 0 && pages.more === null && !pages.loadingMore,
    }
  )
  function askMore(cursor: string) {
    const controller = new AbortController()
    pending = { controller, cursor }
    first.change(v => view(v.items, cursor, { loadingMore: true, manual: v.manual }))
    if (controller.signal.aborted) return
    request(() => run(cursor, controller.signal)).then(
      page => {
        if (controller.signal.aborted) return
        pending = null
        first.change(v => {
          const items = appendUnique(v.items, page.items, keyOf)
          return view(items, page.next === cursor ? null : page.next, {
            manual: items.length === v.items.length,
          })
        })
      },
      (error: unknown) => {
        if (controller.signal.aborted) return
        pending = null
        first.change(v => view(v.items, cursor, { refusal: refusalOf(error) }))
      }
    )
  }
  return {
    get: first.get,
    subscribe: changed => {
      if (readers === 0 && deadlines) first.change(prune, 'keep-refresh')
      readers++
      let watching = true
      const stop = first.subscribe(() => changed())
      return () => {
        if (!watching) return
        watching = false
        stop()
        if (--readers === 0) {
          stopMore()
          deadlines?.clear()
        }
      }
    },
    retry: first.retry,
    refresh: first.refresh,
    change: to => first.change(v => ({ ...v, items: keep(to(v.items)) })),
  }
}

interface Watched<S> {
  getState: () => S
  subscribe: (changed: () => void) => () => void
  getInitialState?: () => S
}

// A value a store holds (an account's store, or a P2P identity's): `select` says which state it
// is in. `retry` asks the store to load it again, where it can.
export function fromStore<S, T>(
  time: Time,
  store: Watched<S>,
  select: (state: S, make: LoadMaker<T>) => Load<T>,
  retry: (() => void) | null = null,
  deadlineMs = LOAD_DEADLINE_MS
): Live<Load<T>> {
  let since: number | null = null
  const make = (from: 'now' | 'first'): LoadMaker<T> => ({
    loading: () => {
      if (from === 'now' && since === null) since = time.elapsed()
      const at = from === 'now' ? (since as number) : time.elapsed()
      return new Load<T>(minted, { status: 'loading', overdueAt: at + deadlineMs }, retry)
    },
    ready: value => new Load<T>(minted, { status: 'ready', value, stale: null }, retry),
    empty: () => new Load<T>(minted, { status: 'empty' }, retry),
    failed: error =>
      new Load<T>(minted, { status: 'failed', refusal: refusalOf(error), retryAt: null }, retry),
    waiting: why => new Load<T>(minted, { status: 'waiting', why }, retry),
  })
  const same = (a: Load<T>, b: Load<T>) => {
    const x = read(a)
    const y = read(b)
    if (x.status !== y.status) return false
    if (x.status === 'ready' && y.status === 'ready') return Object.is(x.value, y.value)
    if (x.status === 'loading' && y.status === 'loading') return x.overdueAt === y.overdueAt
    if (x.status === 'failed' && y.status === 'failed')
      return x.refusal.kind === y.refusal.kind && x.refusal.message === y.refusal.message
    if (x.status === 'waiting' && y.status === 'waiting') return x.why === y.why
    return true
  }
  const kept = (pick: () => Load<T>) => {
    let held: Load<T> | null = null
    return () => {
      const next = pick()
      if (held === null || !same(held, next)) held = next
      return held
    }
  }
  const now = make('now')
  return {
    get: kept(() => {
      const load = select(store.getState(), now)
      if (load.status !== 'loading') since = null
      return load
    }),
    subscribe: changed => store.subscribe(changed),
    ...(store.getInitialState
      ? { initial: kept(() => select(store.getInitialState!(), make('first'))) }
      : {}),
  }
}

// The same over a live value (what a place feature hands out).
export const fromLive = <S, T>(
  time: Time,
  live: Live<S>,
  select: (state: S, make: LoadMaker<T>) => Load<T>,
  retry: (() => void) | null = null
): Live<Load<T>> =>
  fromStore(
    time,
    {
      getState: live.get,
      subscribe: live.subscribe,
      ...(live.initial ? { getInitialState: live.initial } : {}),
    },
    select,
    retry
  )

// Whether a loading load passed its deadline at `elapsed`, and how long until it does.
export const overdueIn = (overdueAt: number, elapsed: number): number =>
  Math.max(0, overdueAt - elapsed)

// Seconds left before a refused load may be asked again.
export const retryIn = (retryAt: number | null, elapsed: number): number =>
  retryAt === null ? 0 : Math.max(0, Math.ceil((retryAt - elapsed) / 1000))

// Read the deadline on mount, then only when the displayed second changes or the
// deadline passes. A suspended tab catches up in one step. An expired clock stays idle.
export function watchLoadTime(
  time: Time,
  at: number,
  ticking: boolean,
  show: (now: number) => void
) {
  let cancel: Cancel | undefined
  const tick = () => {
    const now = time.elapsed()
    const left = at - now
    if (left > 0) {
      const next = ticking ? left % 1000 || 1000 : left
      cancel = time.after(Math.min(MAX_TIMEOUT, Math.ceil(next)), tick)
    }
    show(now)
  }
  tick()
  return () => cancel?.()
}
