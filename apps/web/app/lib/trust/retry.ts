import type { TrustKind } from './policy'
import { fromHeaders, usable, type Trust } from './token'
import {
  afterAnswer,
  declined,
  required,
  startRetry,
  trustRulesLoaded,
  trustRulesReady,
} from './rules'

// Trust around a request: the token and the client id go on, what the answer says about the
// token is kept, and a refusal (429 with `X-Trust-Required`) is answered as the shared rules say
// (`rules.ts`): solve again, wait, or hand the refusal over.

export interface Outgoing {
  url: string
  headers?: Record<string, string>
  // The token the route takes; sign-in class routes say 'signin'.
  kind?: TrustKind
  // A file or preview download: free for accounts, paid by guests.
  media?: boolean
  // The username a sign-in names: its token is bound to it.
  username?: string
}

export interface Incoming {
  status: number
  headers: { get(name: string): string | null }
}

export interface TrustDeps {
  // The origin of the instance these requests are for.
  origin: string
  // Whether the instance advertises trust tokens at all (`parseTrustInfo`).
  advertised(): boolean
  // Whether it wants a token of this kind from this caller (`wants`).
  wants(kind: TrustKind, signedIn: boolean): boolean
  clientId(): string
  // The token a request signed in or not sends: an account's and a guest's are kept apart.
  token(kind: TrustKind, username?: string, signedIn?: boolean): Trust | null
  setToken(kind: TrustKind, trust: Trust | null, username?: string, signedIn?: boolean): void
  // A new token through the solve queue; null when there will be none (cancelled, declined).
  solve(
    kind: TrustKind,
    ask: { priority: 'foreground'; minWork?: number; username?: string; signedIn?: boolean }
  ): Promise<Trust | null>
  serverNow(): number
  sleep(ms: number): Promise<void>
  // Every answer's `Date` header, for the clock offset.
  date?(header: string | null): void
}

// `general`, `signin`, optionally `; level=<n>`.
export const parseRequired = required

const sameOrigin = (url: string, origin: string): boolean => {
  try {
    return new URL(url, origin).origin === new URL(origin).origin
  } catch {
    return false
  }
}

export const withTrust = <Req extends Outgoing, Res extends Incoming>(
  send: (req: Req) => Promise<Res>,
  deps: TrustDeps
): ((req: Req) => Promise<Res>) => {
  const solving = new Map<string, Promise<Trust | null>>()
  // Requests refused together wait for one solve.
  const solve = (
    kind: TrustKind,
    minWork: number | null,
    username: string | undefined,
    signedIn: boolean
  ): Promise<Trust | null> => {
    const name = { signedIn, ...(username === undefined ? {} : { username }) }
    if (minWork !== null) return deps.solve(kind, { priority: 'foreground', minWork, ...name })
    const key = `${kind}:${username ?? ''}:${signedIn}`
    const running = solving.get(key)
    if (running) return running
    const started = deps
      .solve(kind, { priority: 'foreground', ...name })
      .finally(() => solving.delete(key))
    solving.set(key, started)
    return started
  }
  const held = (kind: TrustKind, username: string | undefined, signedIn: boolean): Trust | null => {
    const t = deps.token(kind, username, signedIn)
    return t && usable(t, deps.serverNow()) ? t : null
  }

  return async req => {
    if (!deps.advertised() || !sameOrigin(req.url, deps.origin)) return send(req)
    const signedIn = Object.keys(req.headers ?? {}).some(h => h.toLowerCase() === 'authorization')
    if (req.media && signedIn) return send(req)
    if (!trustRulesLoaded()) await trustRulesReady()
    const first = req.kind ?? 'general'
    let state = startRetry(first, deps.wants(first, signedIn))
    for (;;) {
      const { kind } = state
      const username = kind === 'signin' ? req.username : undefined
      let trust = state.wanted ? held(kind, username, signedIn) : null
      if (state.wanted && !trust && !state.declined) {
        trust = await solve(kind, state.minWork, username, signedIn)
        if (trust === null) state = declined(state)
      }
      const headers = { ...req.headers }
      if (!signedIn || kind === 'signin') headers['X-Trust-Client'] = deps.clientId()
      if (trust) headers['X-Trust-Token'] = trust.token
      const res = await send({ ...req, headers })
      deps.date?.(res.headers.get('date'))
      const [next, step] = afterAnswer(state, {
        status: res.status,
        required: res.headers.get('x-trust-required'),
        retryAfter: res.headers.get('retry-after'),
        carried: trust !== null,
      })
      const current = () => deps.token(kind, username, signedIn)?.token === trust?.token
      if (trust && step.dropToken && current()) deps.setToken(kind, null, username, signedIn)
      if (!step.send) {
        const seen = trust && !step.dropToken ? fromHeaders(trust, res.headers) : null
        if (seen && seen !== trust && current()) deps.setToken(kind, seen, username, signedIn)
        return res
      }
      if (step.afterMs > 0) await deps.sleep(step.afterMs)
      state = next
    }
  }
}
