// Where a server's onboarding is kept: on the instance for a hosted server, in signed `onb` docs
// for a P2P one. Screens read and save it through `OnboardingSource` and never ask which.
import { refusalOf } from './api_errors'
import {
  decode,
  type MyOnboarding,
  type OnboardingConfig,
  type ServerOnboarding,
  type WaitingMember as ApiWaiting,
} from './api/gen'
import {
  assembleOnboarding,
  ONB_PARTS,
  type Problem,
  ready,
  rulesChanged,
  splitOnboarding,
  validateOnboardingP2p,
} from './automation'
import { canView, everyoneSees, rulesOf } from './p2p/acl/rules'
import type { Summary } from './p2p/acl/summary'
import { type Docs, docFits, onboardingOf } from './p2p/automation_docs'
import { canonical } from './p2p/canonical'
import type { Local } from './p2p/limits'
import { chanFactsOf, channelsOf, managesAutomationsIn, permsOf } from './p2p/state'

export type { OnboardingConfig }

export interface OnboardingState {
  enabled: boolean
  // Goes up on every save of a hosted config; null on a P2P server, whose parts change one by one.
  version: number | null
  rulesVersion: number
  config: OnboardingConfig
  // Who saved what applies: the hosted owner (shown to managers only), or the P2P identities
  // whose parts apply.
  savedBy: string[]
}

export type Saved = { ok: OnboardingState } | { problems: Problem[] }

export interface OnboardingSource {
  load(): Promise<OnboardingState>
  save(config: OnboardingConfig): Promise<Saved>
  // Asks every member to agree to the rules again (a new rules version). With `hold`, a hosted
  // server also locks members who are behind until they agree; a P2P server has no such lock and
  // its moderators send members to the waiting room one by one.
  reprompt(hold: boolean): Promise<OnboardingState>
}

export const NO_RULES = 'There are no rules to agree to'

export const NOT_MANAGER = "You can't manage automations in this server"
export const NO_DOC_CHANNEL = 'This server needs a text channel everyone can view'

export interface HostedOnboardingApi {
  serverOnboarding(name: string): Promise<ServerOnboarding>
  saveServerOnboarding(name: string, config: OnboardingConfig): Promise<ServerOnboarding>
  askToAgreeAgain(name: string, hold: boolean): Promise<ServerOnboarding>
}

const hostedState = (o: ServerOnboarding): OnboardingState => ({
  enabled: o.enabled,
  version: o.version,
  rulesVersion: o.rules_version,
  config: o.config,
  savedBy: o.owner ? [o.owner] : [],
})

export const hostedOnboarding = (api: HostedOnboardingApi, server: string): OnboardingSource => ({
  load: async () => hostedState(await api.serverOnboarding(server)),
  save: async config => {
    try {
      return { ok: hostedState(await api.saveServerOnboarding(server, config)) }
    } catch (e) {
      const { problems } = refusalOf(e)
      if (problems.length) return { problems: [...problems] }
      throw e
    }
  },
  reprompt: async hold => hostedState(await api.askToAgreeAgain(server, hold)),
})

// What the P2P adapter needs of a device's P2P servers.
export interface P2pDocHost {
  readonly me: string
  readonly local: Pick<Local, 'display'>
  sumOf(room: string): Summary
  docsOf(room: string): Promise<Docs>
  postDoc(room: string, kind: 'onb', ch: string, content: Record<string, unknown>): Promise<string>
}

const textChannels = (s: Summary, lim: Local['display']) =>
  channelsOf(s, lim)
    .filter(c => c.kind === 'text')
    .map(c => c.id)

// Where docs go: the first text channel everyone in the server sees.
const docChannel = (s: Summary, lim: Local['display']) => {
  const facts = chanFactsOf(s)
  return textChannels(s, lim).find(ch => everyoneSees(facts, ch)) ?? null
}

const placeOf = (s: Summary, me: string, lim: Local['display']) => {
  const facts = chanFactsOf(s)
  const text = textChannels(s, lim)
  return {
    rules: rulesOf(s.rules),
    textChannels: text,
    roles: Object.fromEntries(Object.entries(s.roles).map(([id, r]) => [id, r.bits])),
    ownerBits: permsOf(s, me),
    views: text.filter(ch => canView(facts, me, ch)),
  }
}

const configOf = (x: unknown): OnboardingConfig => {
  const read = decode.OnboardingConfig.parse(x)
  return read.ok ? read.value : {}
}

const p2pState = (docs: Docs): OnboardingState => {
  const parts = onboardingOf(docs)
  const config = configOf(
    assembleOnboarding(
      Object.fromEntries(ONB_PARTS.flatMap(p => (parts[p] ? [[p, parts[p]]] : [])))
    )
  )
  return {
    enabled: config.enabled === true,
    version: null,
    rulesVersion: config.rules?.version ?? 0,
    config,
    savedBy: parts.savedBy,
  }
}

export const p2pOnboarding = (host: P2pDocHost, room: string): OnboardingSource => {
  const load = async () => {
    await ready()
    return p2pState(await host.docsOf(room))
  }
  // Posts the parts of `config` that changed; `bump` raises the rules version even when the rules
  // read the same.
  const write = async (config: OnboardingConfig, bump: boolean): Promise<Saved> => {
    const before = await load()
    const s = host.sumOf(room)
    if (!managesAutomationsIn(s, host.me)) throw new Error(NOT_MANAGER)
    const rules = config.rules ?? {}
    const version =
      bump || rulesChanged(before.config.rules ?? {}, rules)
        ? before.rulesVersion + 1
        : before.rulesVersion
    const next = { ...config, rules: { ...rules, version } }
    const problems = validateOnboardingP2p(next, placeOf(s, host.me, host.local.display))
    if (problems.length) return { problems }
    const was = splitOnboarding(before.config)
    const now = splitOnboarding(next)
    if (!was || !now) return { problems: [{ path: '', reason: 'missing' }] }
    const changed = ONB_PARTS.filter(p => canonical(was[p]) !== canonical(now[p]))
    const docs = changed.map(part => ({ part, v: 1, body: now[part] }))
    const big = docs.filter(d => !docFits(d)).map(d => ({ path: d.part, reason: 'too_big' }))
    if (big.length) return { problems: big }
    if (!docs.length) return { ok: before }
    const ch = docChannel(s, host.local.display)
    if (!ch) throw new Error(NO_DOC_CHANNEL)
    for (const doc of docs) await host.postDoc(room, 'onb', ch, doc)
    return { ok: await load() }
  }
  return {
    load,
    save: config => write(config, false),
    reprompt: async () => {
      const before = await load()
      if (!before.config.rules?.items?.length) throw new Error(NO_RULES)
      const saved = await write(before.config, true)
      if ('problems' in saved) throw new Error(NO_RULES)
      return saved.ok
    },
  }
}

// A member's own way in: where they stand, agreeing to the rules and answering the questions.
// Hosted servers keep it on the instance; on a P2P server the device keeps it and the members who
// let people in act on it.
export interface MyJoining {
  state: 'in' | 'pending' | 'held' | 'rules'
  missing: Record<string, unknown>[]
  rulesVersion: number | null
  // The rules version a member is asked to agree to by banner while they are behind it.
  rulesDue: number | null
  answers: Record<string, string[]>
}

export interface JoinSteps {
  mine(): Promise<MyJoining>
  agree(version: number): Promise<MyJoining>
  answer(answers: Record<string, string[]>): Promise<MyJoining>
  check(): Promise<MyJoining>
}

export interface HostedJoinApi {
  serverOnboarding(name: string): Promise<ServerOnboarding>
  agreeServerRules(name: string, version: number): Promise<MyOnboarding>
  answerServerOnboarding(name: string, answers: Record<string, string[]>): Promise<MyOnboarding>
  checkServerOnboarding(name: string): Promise<MyOnboarding>
}

const hostedJoining = (o: MyOnboarding): MyJoining => ({
  state: o.state,
  missing: o.missing,
  rulesVersion: o.rules_version,
  rulesDue: o.rules_due,
  answers: o.answers,
})

const IN: MyJoining = { state: 'in', missing: [], rulesVersion: null, rulesDue: null, answers: {} }

export const hostedJoinSteps = (api: HostedJoinApi, server: string): JoinSteps => ({
  mine: async () => {
    const me = (await api.serverOnboarding(server)).me
    return me ? hostedJoining(me) : IN
  },
  agree: async version => hostedJoining(await api.agreeServerRules(server, version)),
  answer: async answers => hostedJoining(await api.answerServerOnboarding(server, answers)),
  check: async () => hostedJoining(await api.checkServerOnboarding(server)),
})

// What the P2P adapter needs of a device's P2P servers.
export interface P2pJoinHost {
  myAdmission(room: string): Promise<{
    state: 'in' | 'pending' | 'held'
    missing: Record<string, unknown>[]
    rulesVersion: number | null
    rulesDue: number | null
    answers: Record<string, string[]>
  }>
  answerOnboarding(
    room: string,
    v: number | null,
    answers: Record<string, string[]> | null
  ): Promise<boolean>
}

export const p2pJoinSteps = (host: P2pJoinHost, room: string): JoinSteps => {
  const mine = () => host.myAdmission(room)
  return {
    mine,
    agree: async version => {
      await host.answerOnboarding(room, version, null)
      return mine()
    },
    answer: async answers => {
      await host.answerOnboarding(room, null, answers)
      return mine()
    },
    check: async () => {
      const now = await mine()
      if (now.state === 'pending') await host.answerOnboarding(room, now.rulesVersion, null)
      return mine()
    },
  }
}

// The members of a server who wait to be let in, as its moderators see and act on them.
export interface WaitingMember {
  // The username on a hosted server, the identity key on a P2P one.
  id: string
  // The name shown for them.
  name: string
  state: 'pending' | 'held'
  joinedAt: number | null
  missing: string[]
  answers: Record<string, string[]>
}

export interface WaitingList {
  list(): Promise<WaitingMember[]>
  letIn(id: string, anyway: boolean): Promise<void>
  hold(id: string, reason?: string): Promise<void>
}

export interface HostedWaitingApi {
  waitingMembers(
    name: string,
    cursor?: string
  ): Promise<{ items: ApiWaiting[]; next: string | null }>
  letIn(name: string, username: string, anyway: boolean): Promise<unknown>
  sendToWaitingRoom(name: string, username: string, reason?: string): Promise<unknown>
}

const kindsOf = (missing: Record<string, unknown>[]) => missing.map(m => String(m.kind))

export const hostedWaiting = (api: HostedWaitingApi, server: string): WaitingList => ({
  list: async () => {
    const out: WaitingMember[] = []
    let cursor: string | undefined
    do {
      const page = await api.waitingMembers(server, cursor)
      for (const w of page.items)
        out.push({
          id: w.user.username,
          name: w.user.display_name,
          state: w.state === 'held' ? 'held' : 'pending',
          joinedAt: w.joined_at * 1000,
          missing: kindsOf(w.missing),
          answers: w.answers,
        })
      cursor = page.next ?? undefined
    } while (cursor)
    return out
  },
  letIn: async (id, anyway) => {
    await api.letIn(server, id, anyway)
  },
  hold: async (id, reason) => {
    await api.sendToWaitingRoom(server, id, reason)
  },
})

export interface P2pWaitingHost {
  waitingList(room: string): Promise<
    {
      ik: string
      state: 'pending' | 'held'
      joinedAt: number | null
      missing: string[]
      answers: Record<string, string[]>
    }[]
  >
  letIn(room: string, ik: string): Promise<void>
  holdMember(room: string, ik: string, reason?: string): Promise<void>
}

// On a P2P server a moderator's Let in always lets in: the role is all a device can give.
export const p2pWaiting = (
  host: P2pWaitingHost,
  room: string,
  nameOf: (ik: string) => string = ik => ik
): WaitingList => ({
  list: async () =>
    (await host.waitingList(room)).map(({ ik, ...row }) => ({ id: ik, name: nameOf(ik), ...row })),
  letIn: id => host.letIn(room, id),
  hold: (id, reason) => host.holdMember(room, id, reason),
})
