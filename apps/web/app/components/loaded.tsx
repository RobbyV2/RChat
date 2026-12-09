'use client'

import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { ChevronDown } from 'lucide-react'
import { IDLE_ACTION, actionRunner, type ActionState } from '../lib/action'
import {
  claimLoadReader,
  fromPages,
  fromRequest,
  overdueIn,
  type Load,
  type LoadSource,
  type Page,
  type Pages,
  type PagesOptions,
  type PagesSource,
  type RequestOptions,
} from '../lib/load'
import type { Key } from '../lib/lists'
import { sendTo, type Ask } from '../lib/asks'
import { useAccount } from '../lib/client/react'
import type { AccountSession } from '../lib/client/session'
import type { Live } from '../lib/place/live'
import { useLive } from '../lib/place/react'
import { time } from '../lib/platform/time'
import { Button } from './controls'
import { ConnectionNotice, ErrorNotice, Notice, useElapsed } from './notices'
import { Held, RowsSkeleton } from './skeletons'
import { Sentinel } from './ui'

const read = claimLoadReader()

// A load as it is now.
// The busy and error state of work a control starts (a dialog's confirm button): `run(work)`
// runs it unless one already runs, and `fail(line)` shows a line of the form's own.
export function useAction() {
  const [state, setState] = useState<ActionState>(IDLE_ACTION)
  const shown = useRef(true)
  useEffect(() => {
    shown.current = true
    return () => {
      shown.current = false
    }
  }, [])
  const run = useMemo(() => actionRunner(setState, () => shown.current), [])
  const fail = (error: string | null) => setState({ busy: false, error })
  return { ...state, run, fail }
}

export const useLoad = <T,>(live: Live<Load<T>>): Load<T> => useLive(live)

// What one request fetches, asked for while this component is on screen and again when `deps`
// change.
export function useRequest<T>(
  run: (signal: AbortSignal) => Promise<T>,
  deps: readonly unknown[],
  options?: RequestOptions<T>
): Load<T> {
  return useSource(run, deps, options)[0]
}

// The same with its source, for a screen that asks again (`refresh`) or changes what it holds
// (`change`) after the person acts.
export function useSource<T>(
  run: (signal: AbortSignal) => Promise<T>,
  deps: readonly unknown[],
  options?: RequestOptions<T>
): [Load<T>, LoadSource<T>] {
  const source = useMemo(() => fromRequest(time(), run, options), deps)
  return [useLive(source), source]
}

const never = new Promise<never>(() => {})
const NO_EVENTS: readonly string[] = []

// `work` for the account, as a session of it. An answer that arrives after the account's session
// changed never shows.
function useInSession<A extends unknown[], T>(
  work: (account: AccountSession, ...args: A) => Promise<T>
): [(...args: A) => Promise<T>, AccountSession, unknown] {
  const account = useAccount()
  const mark = account.lifetime.sessionMark()
  const current = <V,>(value: V) => (mark === account.lifetime.sessionMark() ? value : never)
  return [
    (...args) =>
      work(account, ...args).then(current, (error: unknown) =>
        Promise.resolve(current(null)).then(() => Promise.reject(error))
      ),
    account,
    mark,
  ]
}

// The requests `name` gives, sent to the account's instance.
const useAsked = <A extends unknown[], T>(name: (...args: A) => Ask<T>) =>
  useInSession((account, ...args: A) => sendTo(account, name(...args)))

// What the account's own code fetches (`work` is a function of app/lib that takes the account),
// for a request with rules of its own, under the same guard.
export function useAccountWork<T>(
  work: (account: AccountSession, signal: AbortSignal) => Promise<T>,
  deps: readonly unknown[],
  options?: RequestOptions<T>
): [Load<T>, LoadSource<T>] {
  const [guarded, account, mark] = useInSession(work)
  return useSource(guarded, [account, mark, ...deps], options)
}

// What one request to the account's instance fetches (`name` says which, from `ask`), asked again
// when the account, its session or `deps` change.
export function useAccountRequest<T>(
  name: (signal: AbortSignal) => Ask<T>,
  deps: readonly unknown[],
  options?: RequestOptions<T>
): Load<T> {
  return useAccountSource(name, deps, options)[0]
}

export function useAccountSource<T>(
  name: (signal: AbortSignal) => Ask<T>,
  deps: readonly unknown[],
  options?: RequestOptions<T>
): [Load<T>, LoadSource<T>] {
  const [guarded, account, mark] = useAsked(name)
  return useSource(guarded, [account, mark, ...deps], options)
}

// Asks `source` again on each of the window's `events`, and with `front` when the window comes
// back to the front.
export function useRefreshOn(
  source: { refresh(): void },
  { front = false, events = NO_EVENTS }: { front?: boolean; events?: readonly string[] }
) {
  useEffect(() => {
    const again = () => source.refresh()
    const shown = () => {
      if (document.visibilityState === 'visible') source.refresh()
    }
    for (const event of events) window.addEventListener(event, again)
    if (front) {
      window.addEventListener('focus', shown)
      document.addEventListener('visibilitychange', shown)
    }
    return () => {
      for (const event of events) window.removeEventListener(event, again)
      window.removeEventListener('focus', shown)
      document.removeEventListener('visibilitychange', shown)
    }
  }, [source, front, events])
}

// Asks `source` again when `mark` changes (a revision of what it shows), keeping what is on
// screen meanwhile.
export function useRefreshWhen(source: { refresh(): void }, mark: unknown) {
  const seen = useRef({ source, mark })
  useEffect(() => {
    if (seen.current.source === source && !Object.is(seen.current.mark, mark)) source.refresh()
    seen.current = { source, mark }
  }, [source, mark])
}

// A list fetched a page at a time.
export function usePages<T>(
  run: (cursor: string | null, signal: AbortSignal) => Promise<Page<T>>,
  keyOf: (item: T) => Key,
  deps: readonly unknown[],
  options?: PagesOptions<T>
): [Load<Pages<T>>, PagesSource<T>] {
  const source = useMemo(() => fromPages(time(), run, keyOf, options), deps)
  return [useLive(source), source]
}

function Loading({
  overdueAt,
  retry,
  skeleton,
  hold,
  what,
}: {
  overdueAt: number
  retry: (() => void) | null
  skeleton: ReactNode
  hold: boolean
  what: string
}) {
  const now = useElapsed(overdueAt)
  if (overdueIn(overdueAt, now) > 0) {
    if (skeleton === null) return null
    const drawn = skeleton ?? <RowsSkeleton rows={3} label={`Loading ${what}`} />
    return hold ? <Held>{drawn}</Held> : <>{drawn}</>
  }
  return <Notice line={`Still loading ${what}.`} icon="none" retry={retry} />
}

// A list of the account's instance, fetched a page at a time.
export function useAccountPages<T>(
  name: (cursor: string | null, signal: AbortSignal) => Ask<Page<T>>,
  keyOf: (item: T) => Key,
  deps: readonly unknown[],
  options?: PagesOptions<T>
): [Load<Pages<T>>, PagesSource<T>] {
  const [guarded, account, mark] = useAsked(name)
  return usePages(guarded, keyOf, [account, mark, ...deps], options)
}

// The way to the next page of a list: a button, or with `auto` a marker that asks once it
// scrolls into view. A page that was refused says so here, with a way to ask again.
export function More<T>({
  pages,
  auto = false,
  label = 'Show more',
}: {
  pages: Pages<T>
  auto?: boolean
  label?: string
}) {
  if (pages.refusal)
    return (
      <ErrorNotice
        refusal={pages.refusal}
        lead="Could not load more."
        retry={pages.more}
        retryAt={pages.retryAt}
      />
    )
  if (!pages.more && !pages.loadingMore) return null
  if (auto && !pages.manual) {
    if (pages.loadingMore)
      return (
        <p role="status" className="text-sm text-on-surface-variant">
          Loading more…
        </p>
      )
    if (pages.more) return <Sentinel key={pages.items.length} onVisible={pages.more} />
  }
  return (
    <Button
      icon={ChevronDown}
      busy={pages.loadingMore ? 'keep-focus' : false}
      onClick={pages.more ?? undefined}
      place="max-w-full self-start"
    >
      {label}
    </Button>
  )
}

type LoadDisplay = {
  what: string
  empty: ReactNode
  skeleton: ReactNode
  hold: boolean
}

type Presented<T> =
  { ready: true; value: T; notice: ReactNode } | { ready: false; notice: ReactNode }

// Both a fresh screen and one that already knows the value get the same waiting,
// failure and retry rules. Only a ready load supplies a replacement value.
function presentLoad<T>(load: Load<T>, { what, empty, skeleton, hold }: LoadDisplay): Presented<T> {
  const view = read(load)
  const retry = load.retry
  switch (view.status) {
    case 'ready':
      return {
        ready: true,
        value: view.value,
        notice: view.stale && (
          <ErrorNotice
            refusal={view.stale}
            lead={`Could not refresh ${what}.`}
            retry={retry}
            retryAt={view.retryAt}
          />
        ),
      }
    case 'loading':
      return {
        ready: false,
        notice: (
          <Loading
            overdueAt={view.overdueAt}
            retry={retry}
            skeleton={skeleton}
            hold={hold}
            what={what}
          />
        ),
      }
    case 'empty':
      return {
        ready: false,
        notice:
          typeof empty === 'string' ? (
            <p
              data-load-empty
              role="status"
              className="text-sm wrap-anywhere text-on-surface-variant"
            >
              {empty}
            </p>
          ) : (
            empty
          ),
      }
    case 'failed':
      return {
        ready: false,
        notice: (
          <ErrorNotice
            refusal={view.refusal}
            lead={`Could not load ${what}.`}
            retry={retry}
            retryAt={view.retryAt}
          />
        ),
      }
    case 'waiting':
      return { ready: false, notice: <ConnectionNotice why={view.why} retry={retry} /> }
  }
}

// Show a delayed skeleton during a new load. A screen that has reserved its height
// can set hold to false. A null skeleton draws nothing until the deadline.
export function Loaded<T>({
  load,
  skeleton,
  hold = true,
  empty = 'Nothing here yet.',
  what = 'this',
  children,
}: Partial<LoadDisplay> & {
  load: Load<T>
  children: (value: T) => ReactNode
}) {
  const screen = presentLoad(load, { what, empty, skeleton, hold })
  return (
    <>
      {screen.notice}
      {screen.ready && children(screen.value)}
    </>
  )
}

// Keep the known value on screen while loading and let the caller place the notice
// beside it. A ready value may itself be null or undefined.
export function Refreshed<T>({
  load,
  known,
  what = 'this',
  children,
}: {
  load: Load<T>
  known: T
  what?: string
  children: (value: T, notice: ReactNode) => ReactNode
}) {
  const screen = presentLoad(load, { what, empty: null, skeleton: null, hold: false })
  return <>{children(screen.ready ? screen.value : known, screen.notice)}</>
}
