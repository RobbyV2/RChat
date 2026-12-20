import type { ChallengeAnswer, ChallengeAsk, SolutionBody, TokenAnswer } from '../api/gen'
import { solver } from '../platform/puzzle_solver'
import { time } from '../platform/time'
import { hostOf } from '../qualified'
import { defineSetting, readLocal, writeLocal, type SettingPlace } from '../settings'
import { cell } from '../place/live'
import { cancelRunning, confirmSlow, deviceQueue, showCheck, type Priority } from './checks'
import { clientId as deviceClientId } from './client_id'
import { RATES, estimateMs, needsConfirm } from './estimate'
import { parseTrustInfo, parseTrustSettings, wants, type TrustInfo, type TrustKind } from './policy'
import type { Turn } from './queue'
import { withTrust, type Incoming, type Outgoing, type TrustDeps } from './retry'
import { renewInMs, trustRulesLoaded, trustRulesReady } from './rules'
import {
  clockOffset,
  fromSignIn,
  fromTokenAnswer,
  offsetOf,
  parseStored,
  pushOffset,
  renewDue,
  serialize,
  usable,
  type Trust,
} from './token'

// The trust tokens of one connection to an instance: its account's (or guest's) general token,
// kept per account through the device's storage so every tab of that account shares it, the
// sign-in tokens of its forms in memory, the server's clock, and the solves that make them.

export const storedTrust = defineSetting<Trust | null, [string]>({
  scope: 'account',
  key: owner => `rchat_trust:${owner}`,
  decode: parseStored,
  encode: t => (t ? serialize(t) : null),
})

const DEVICE = { get: readLocal, set: (key: string, value: string) => void writeLocal(key, value) }

// The bootstrap calls a holder makes: they carry no token.
export interface HolderEnv {
  origin: () => string
  // The instance's discovery document.
  info: () => unknown
  place: SettingPlace
  signedIn: () => boolean
  challenge: (
    ask: ChallengeAsk,
    headers: Record<string, string>,
    signal?: AbortSignal
  ) => Promise<ChallengeAnswer>
  redeem: (
    body: SolutionBody,
    headers: Record<string, string>,
    signin: boolean,
    signal?: AbortSignal
  ) => Promise<TokenAnswer>
}

export interface HolderState {
  // An answer from the API was a page from something in front of the instance.
  proxyPage: boolean
  // The general token changed (a solve, a renewal, a sign-in, a drop).
  changed: number
}

export interface Ask {
  priority: Priority
  minWork?: number
  username?: string
  // Whether the request the token is for is signed in; the connection's state by default.
  signedIn?: boolean
}

const nameKey = (username: string | undefined) => username?.toLowerCase() ?? ''

const GUEST = '~guest'

// Sign-in tokens, per instance origin and username: bound to the device's client id for that
// origin, so any connection to it may use one (a form may sign in on another connection).
const SIGNINS = new Map<string, Trust>()

export class TrustHolder {
  private settings = parseTrustSettings({})
  private samples: number[] = []
  // The general tokens held in memory: the account's while its name is not known yet (during a
  // sign-in) and where storage fails, and the guest's.
  private kept: { account: Trust | null; guest: Trust | null } = { account: null, guest: null }
  // Why the last solve gave no token, when it was the server that said no.
  failure: unknown = null
  // The signed-in account's name, once known: its general token is kept under it. A request
  // without a session uses the guest's.
  account: () => string | null = () => null
  readonly state = cell<HolderState>({ proxyPage: false, changed: 0 })

  constructor(private env: HolderEnv) {}

  get origin() {
    return this.env.origin()
  }

  info(): TrustInfo | null {
    return parseTrustInfo(this.env.info())
  }

  advertised(): boolean {
    return this.info() !== null
  }

  useSettings(raw: unknown) {
    this.settings = parseTrustSettings(raw)
  }

  // Whether this instance asks this caller for a token of `kind`. False until the shared rules
  // are loaded: a request waits for them before it asks.
  wants(kind: TrustKind, signedIn = this.env.signedIn()): boolean {
    return trustRulesLoaded() && wants(this.info(), this.settings, kind, signedIn)
  }

  // Whether guests pay for files, so a guest loads every file with a request that can.
  guestsPay(): boolean {
    return this.wants('general', false)
  }

  serverNow(): number {
    return time().now() + offsetOf(this.samples)
  }

  date(header: string | null) {
    if (header === null || !trustRulesLoaded()) return
    const sample = clockOffset(header, time().now())
    if (sample !== null) this.samples = pushOffset(this.samples, sample)
  }

  clientId(): string {
    return deviceClientId(DEVICE, this.env.origin())
  }

  private signinKey(username: string | undefined) {
    return `${this.env.origin()}|${nameKey(username)}`
  }

  private owner(signedIn: boolean): string | null {
    return signedIn ? this.account() : GUEST
  }

  token(kind: TrustKind, username?: string, signedIn = this.env.signedIn()): Trust | null {
    if (kind === 'signin') return SIGNINS.get(this.signinKey(username)) ?? null
    const kept = signedIn ? this.kept.account : this.kept.guest
    const owner = this.owner(signedIn)
    return owner === null ? kept : (storedTrust.read(this.env.place, owner) ?? kept)
  }

  setToken(
    kind: TrustKind,
    trust: Trust | null,
    username?: string,
    signedIn = this.env.signedIn()
  ) {
    if (kind === 'signin') {
      if (trust) SIGNINS.set(this.signinKey(username), trust)
      else SIGNINS.delete(this.signinKey(username))
      return
    }
    this.kept = signedIn ? { ...this.kept, account: trust } : { ...this.kept, guest: trust }
    const owner = this.owner(signedIn)
    if (owner !== null) storedTrust.write(this.env.place, trust, owner)
    this.state.set(s => ({ ...s, changed: s.changed + 1 }))
  }

  // A general token from a sign-in answer (its `trust` field), for the account it signed in:
  // requests with the new session use it before the account's name is known.
  grant(answer: unknown, account: string) {
    const trust = fromSignIn(answer)
    if (!trust) return
    this.kept = { ...this.kept, account: trust }
    storedTrust.write(this.env.place, trust, account)
    this.state.set(s => ({ ...s, changed: s.changed + 1 }))
  }

  // Another instance: nothing held in memory carries over.
  reset() {
    this.kept = { account: null, guest: null }
    this.samples = []
    this.noteProxyPage(false)
  }

  // Signing out: the token goes with the session it was bound to.
  forget() {
    this.setToken('general', null)
  }

  // A sign-in form solves ahead for the username typed, so the token is usually ready when the
  // button is pressed.
  prefetch(username: string) {
    const name = username.trim()
    if (!name || !this.advertised() || !trustRulesLoaded() || !this.wants('signin', false)) return
    if (this.usable('signin', name, false)) return
    void this.solve('signin', { priority: 'form', username: name, signedIn: false })
  }

  // The account's token as the settings show it.
  view(): { wanted: boolean; expiresAt: number | null; serverNow: number } {
    const wanted = this.advertised() && this.wants('general')
    const held = this.usable()
    return { wanted, expiresAt: held?.expiresAt ?? null, serverNow: this.serverNow() }
  }

  usable(kind: TrustKind = 'general', username?: string, signedIn?: boolean): Trust | null {
    const t = this.token(kind, username, signedIn)
    return t && trustRulesLoaded() && usable(t, this.serverNow()) ? t : null
  }

  // Milliseconds until the general token is due for renewal; null without one.
  renewInMs(): number | null {
    const t = this.token('general')
    return t && trustRulesLoaded() ? renewInMs(t, this.serverNow()) : null
  }

  // A new token through the device's queue; null when there is none (cancelled, declined, or
  // the server said no: then `failure` says why).
  solve(kind: TrustKind, ask: Ask): Promise<Trust | null> {
    const origin = this.env.origin()
    const signedIn = ask.signedIn ?? this.env.signedIn()
    const owner = this.owner(signedIn) ?? '~account'
    const key = [origin, owner, kind, nameKey(ask.username), ask.minWork ?? ''].join('|')
    const handle = deviceQueue().add(
      ask.priority,
      turn => this.mint(kind, { ...ask, signedIn }, turn, () => handle.cancel()),
      key
    )
    return handle.done.then(
      trust => {
        this.failure = null
        if (trust) this.setToken(kind, trust, ask.username, signedIn)
        return trust
      },
      () => null
    )
  }

  // A token that is not due for renewal and is not `stale`: the one held (another tab may have
  // renewed it), or a new one solved at `priority`.
  async fresh(priority: Priority, stale: string | null = null): Promise<string | null> {
    if (!trustRulesLoaded()) await trustRulesReady().catch(() => {})
    const held = this.usable()
    if (held && held.token !== stale && !renewDue(held, this.serverNow())) return held.token
    return (await this.solve('general', { priority }))?.token ?? null
  }

  // The token a realtime connection signs in with: the one held, or a new one solved at the
  // socket's priority; null when none could be made. Null at once, without waiting, when the
  // instance asks for none, so such a socket opens as it always did.
  socketToken(): Promise<string | null> | null {
    if (!this.advertised()) return null
    if (trustRulesLoaded() && !this.wants('general')) return null
    return this.socketTokenLater()
  }

  private async socketTokenLater(): Promise<string | null> {
    if (!trustRulesLoaded()) await trustRulesReady().catch(() => {})
    if (!this.wants('general')) return null
    const held = this.usable()
    if (held) return held.token
    return (await this.solve('general', { priority: 'socket' }))?.token ?? null
  }

  // A request through `send` carries this connection's tokens and answers refusals. Requests
  // refused together share one solve: the device's queue joins asks for the same token.
  send<Res extends Incoming>(send: (req: Outgoing) => Promise<Res>, req: Outgoing): Promise<Res> {
    return withTrust(send, (this.trustDeps ??= this.deps()))(req)
  }

  private trustDeps: TrustDeps | null = null

  noteProxyPage(seen: boolean) {
    this.state.set(s => (s.proxyPage === seen ? s : { ...s, proxyPage: seen }))
  }

  private deps(): TrustDeps {
    // eslint-disable-next-line @typescript-eslint/no-this-alias
    const holder = this
    return {
      get origin() {
        return holder.env.origin()
      },
      advertised: () => this.advertised(),
      wants: (kind, signedIn) => this.wants(kind, signedIn),
      clientId: () => this.clientId(),
      token: (kind, username, signedIn) => this.token(kind, username, signedIn),
      setToken: (kind, trust, username, signedIn) => this.setToken(kind, trust, username, signedIn),
      solve: (kind, ask) => this.solve(kind, ask),
      serverNow: () => this.serverNow(),
      sleep: ms => new Promise(resolve => time().after(ms, resolve)),
      date: header => this.date(header),
    }
  }

  private async mint(
    kind: TrustKind,
    ask: Ask,
    turn: Turn,
    cancel: () => void
  ): Promise<Trust | null> {
    const origin = this.env.origin()
    const headers: Record<string, string> =
      !ask.signedIn || kind === 'signin' ? { 'X-Trust-Client': this.clientId() } : {}
    let challenge: ChallengeAnswer
    try {
      challenge = await this.env.challenge(
        {
          algs: ['s256'],
          ...(kind === 'signin' ? { class: 'signin' } : {}),
          ...(ask.username !== undefined ? { username: ask.username } : {}),
          ...(ask.minWork !== undefined ? { min_work: ask.minWork } : {}),
        },
        headers,
        turn.signal
      )
    } catch (e) {
      this.failure = e
      throw e
    }
    const s = solver()
    const oneCore = turn.threads() === 'one'
    const estimate = estimateMs(challenge.work, s.rate() ?? RATES.phone, oneCore ? 1 : s.threads())
    if (needsConfirm(estimate) && !(await confirmSlow(estimate, hostOf(origin) ?? origin)))
      return null
    const shown = showCheck({
      origin,
      account: this.account(),
      kind,
      priority: ask.priority,
      estimateMs: estimate,
      startedAt: time().now(),
      cancel,
    })
    try {
      const solved = await s.solve(
        origin,
        { challenge: challenge.challenge, k: challenge.k, target: challenge.target },
        {
          signal: turn.signal,
          turn: turn.next,
          oneCore,
          onProgress: p => shown.progress(Math.min(1, p.tries / Math.max(1, challenge.work))),
        }
      )
      const answer = await this.env.redeem(
        {
          challenge: challenge.challenge,
          nonces: solved.nonces,
          elapsed_ms: Math.round(solved.elapsedMs),
        },
        headers,
        kind === 'signin',
        turn.signal
      )
      shown.end(false)
      return fromTokenAnswer(answer)
    } catch (e) {
      shown.end(turn.signal.aborted)
      if (!turn.signal.aborted) this.failure = e
      throw e
    }
  }
}

export { cancelRunning }
