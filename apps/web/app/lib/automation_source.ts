// Where a server's onboarding and automations are kept: on the instance for a hosted server, in
// signed `onb` and `auto` docs for a P2P one. Screens read and save them through
// `OnboardingSource` and `AutomationSource` and never ask which.
import { refusalOf } from './api_errors'
import type { Application } from './onboarding_steps'
import { isRecord } from './bytes'
import { outHookOf } from './p2p/out_hooks'
import {
  decode,
  type AutomationRun,
  type AutomationRuns,
  type DryRunBody,
  type MyOnboarding,
  type OnboardingConfig,
  type ServerAutomation,
  type ServerAutomations,
  type ServerOnboarding,
  type WaitingMember as ApiWaiting,
} from './api/gen'
import {
  assembleOnboarding,
  type AutoEvent,
  type AutomationPlace,
  type DryRun,
  checkSave,
  needsProblems,
  ONB_PARTS,
  type Problem,
  ready,
  rulesChanged,
  splitOnboarding,
  validateOnboardingP2p,
} from './automation'
import { canView, rulesOf } from './p2p/acl/rules'
import type { Summary } from './p2p/acl/summary'
import {
  type AutoDoc,
  autoPaused,
  withinCounterLimit,
  type Docs,
  docFits,
  type Held,
  lockedDoc,
  safetyRule,
  onboardingOf,
} from './p2p/automation_docs'
import { b64u, canonical, randomBytes } from './p2p/canonical'
import type { Local } from './p2p/limits'
import {
  chanFactsOf,
  channelsOf,
  docChannel,
  isOwner,
  managesAutomationsIn,
  permsOf,
} from './p2p/state'
import { arr, num, obj, opt, str } from './schema'

export type { OnboardingConfig }

export interface OnboardingState {
  me?: MyJoining
  proof?: ServerOnboarding['proof']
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
  ...(o.me ? { me: hostedJoining(o.me) } : {}),
  ...(o.proof ? { proof: o.proof } : {}),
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
  readonly docs: { roomDocs(room: string): Promise<Docs> }
  postDoc(
    room: string,
    kind: 'onb' | 'auto',
    ch: string,
    content: Record<string, unknown>
  ): Promise<string>
}

const textChannels = (s: Summary, lim: Local['display']) =>
  channelsOf(s, lim)
    .filter(c => c.kind === 'text')
    .map(c => c.id)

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
    return p2pState(await host.docs.roomDocs(room))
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

// One automation of a server as its managers see it.
export interface AutomationRow {
  // The hosted id as text, or the P2P doc id.
  id: string
  name: string
  enabled: boolean
  // The kit that set it up, if one did.
  kit: string | null
  // The automation, in the shape the shared rules read. Channels and roles stay ids; a screen
  // shows an id it doesn't know as one the reader can't see.
  body: Record<string, unknown>
  // `ok`, or why it is paused (hosted only; P2P docs are always `ok`).
  status: string
  statusDetail: string | null
  // Who it runs as: the hosted owner (null while nobody owns it), or the P2P doc's author.
  owner: string | null
  // Runs so far and when it last ran (hosted only).
  runs: number | null
  lastRunAt: number | null
  // Only the server creator, or a P2P room's owners, may change it.
  locked: boolean
}

export interface AutomationState {
  // Every automation paused at once; locked ones keep running.
  paused: boolean
  // Goes up on every hosted change; null on a P2P server.
  version: number | null
  automations: AutomationRow[]
  // Who turned on "Give back roles when people rejoin" (a username, or a P2P member's key);
  // null while it is off.
  roleMemory: string | null
}

export type AutomationSaved = { ok: AutomationRow } | { problems: Problem[] }

// One run of an automation: the instance's record on a hosted server, this device's own on a P2P
// server (the runs other devices made aren't known here).
export interface AutomationRunLine {
  id: string
  // When, in ms.
  at: number
  // `ok`, `skipped`, `paused`, `failed` or `expired`.
  outcome: string
  // The actions done, and those passed over with why, by `aid`.
  done: string[]
  skipped: { aid: string; why: string }[]
  gathered?: { count: number; ids: string[] }[]
  // Why the run as a whole was skipped or paused.
  why: string | null
}

// What an automation would do on a sample event, with nothing done.
export interface TryResult {
  fires: boolean
  trigger: boolean
  conditions: { type: string; met: string }[]
  // Each action, its delay in seconds and the permissions its owner lacks for it.
  actions: { aid: string; type: string; after: number; lacking: string[] }[]
}

export type Tried = { ok: TryResult } | { problems: Problem[] }

export interface AutomationSource {
  list(): Promise<AutomationState>
  create(body: Record<string, unknown>): Promise<AutomationSaved>
  update(id: string, body: Record<string, unknown>): Promise<AutomationSaved>
  setEnabled(id: string, enabled: boolean): Promise<AutomationSaved>
  remove(id: string): Promise<void>
  // The caller becomes its owner.
  takeover(id: string): Promise<AutomationSaved>
  paused(): Promise<boolean>
  setPaused(paused: boolean): Promise<void>
  // Its runs, newest first.
  runs(id: string): Promise<AutomationRunLine[]>
  // What `body` would do on `event`, as the caller would save it.
  tryIt(body: Record<string, unknown>, event: AutoEvent): Promise<Tried>
  // Turns role memory on (the caller becomes its owner) or off.
  setRoleMemory(on: boolean): Promise<void>
  // Posts its role panel, in place of the one posted before.
  postPanel(id: string): Promise<void>
}

export const LOCKED = 'Only the server creator can change this'
export const NO_AUTOMATION = 'That automation is gone'
export const NEEDS_TEXT = "You don't have every permission this automation uses"

export interface HostedAutomationApi {
  automations(name: string): Promise<ServerAutomations>
  createAutomation(name: string, body: Record<string, unknown>): Promise<ServerAutomation>
  updateAutomation(
    name: string,
    id: number,
    change: { enabled?: boolean; body?: Record<string, unknown> }
  ): Promise<ServerAutomation>
  deleteAutomation(name: string, id: number): Promise<unknown>
  takeOverAutomation(name: string, id: number): Promise<ServerAutomation>
  pauseAutomations(name: string, paused: boolean): Promise<unknown>
  automationRuns(name: string, id: number): Promise<AutomationRuns>
  setRoleMemory(name: string, on: boolean): Promise<unknown>
  postRolePanel(name: string, id: number): Promise<unknown>
  tryAutomation(
    name: string,
    body: Record<string, unknown>,
    event: Record<string, unknown>
  ): Promise<DryRunBody>
}

const isLocked = (body: Record<string, unknown>) => lockedDoc({ id: '', v: 1, body, gone: false })

const hostedRow = (a: ServerAutomation): AutomationRow => ({
  id: String(a.id),
  name: a.name,
  enabled: a.enabled,
  kit: a.kit,
  body: a.body,
  status: a.status,
  statusDetail: a.status_detail,
  owner: a.owner,
  runs: a.runs,
  lastRunAt: a.last_run_at,
  locked: isLocked(a.body),
})

const runDetail = obj({
  gathered: opt(arr(obj({ count: num(), ids: arr(str()) }))),
  done: opt(arr(str())),
  skipped: opt(arr(obj({ aid: str(), why: str() }))),
  why: opt(str()),
  paused: opt(str()),
})

const hostedRun = (r: AutomationRun): AutomationRunLine => {
  const read = runDetail.parse(r.detail)
  const d = read.ok ? read.value : {}
  return {
    id: String(r.id),
    at: r.at * 1000,
    outcome: r.outcome,
    ...(d.gathered ? { gathered: d.gathered } : {}),
    done: d.done ?? [],
    skipped: d.skipped ?? [],
    why: d.why ?? d.paused ?? null,
  }
}

// A refusal that lists problems with the automation, as problems; anything else is thrown on.
const problemsOr = async <T>(
  go: () => Promise<T>
): Promise<{ ok: T } | { problems: Problem[] }> => {
  try {
    return { ok: await go() }
  } catch (e) {
    const { problems } = refusalOf(e)
    if (problems.length) return { problems: [...problems] }
    throw e
  }
}

const hostedSaved = async (save: () => Promise<ServerAutomation>): Promise<AutomationSaved> => {
  const saved = await problemsOr(save)
  return 'ok' in saved ? { ok: hostedRow(saved.ok) } : saved
}

export const hostedAutomations = (api: HostedAutomationApi, server: string): AutomationSource => {
  const list = async (): Promise<AutomationState> => {
    const all = await api.automations(server)
    return {
      paused: all.paused,
      version: all.version,
      automations: all.automations.map(hostedRow),
      roleMemory: all.role_memory,
    }
  }
  return {
    list,
    create: body => hostedSaved(() => api.createAutomation(server, body)),
    update: (id, body) => hostedSaved(() => api.updateAutomation(server, Number(id), { body })),
    setEnabled: (id, enabled) =>
      hostedSaved(() => api.updateAutomation(server, Number(id), { enabled })),
    remove: async id => {
      await api.deleteAutomation(server, Number(id))
    },
    takeover: id => hostedSaved(() => api.takeOverAutomation(server, Number(id))),
    paused: async () => (await list()).paused,
    setPaused: async paused => {
      await api.pauseAutomations(server, paused)
    },
    runs: async id => (await api.automationRuns(server, Number(id))).runs.map(hostedRun),
    setRoleMemory: async on => {
      await api.setRoleMemory(server, on)
    },
    postPanel: async id => {
      await api.postRolePanel(server, Number(id))
    },
    tryIt: (body, event) =>
      problemsOr(async () => {
        const { fires, trigger, conditions, actions } = await api.tryAutomation(
          server,
          body,
          event as unknown as Record<string, unknown>
        )
        return { fires, trigger, conditions, actions }
      }),
  }
}

// What the P2P adapter needs of a device's P2P servers.
export interface P2pAutomationHost extends P2pDocHost {
  readonly emitter: {
    setAutomationsPaused(room: string, paused: boolean): Promise<unknown>
    setRoleMemory(room: string, on: boolean): Promise<unknown>
  }
  readonly runLog: {
    runsOf(
      room: string,
      automation: string
    ): {
      at: number
      event: string
      carried: { aid: string; carried: string }[]
      gathered?: AutomationRunLine['gathered']
    }[]
  }
  tryDoc(room: string, body: unknown, event: AutoEvent): Promise<DryRun>
  readonly presses: { postPanel(room: string, doc: string): Promise<unknown> }
  // Who turned role memory on, null while it is off.
  readonly memory: { memorySetter(room: string): Promise<string | null> }
}

const p2pRun = (
  r: {
    at: number
    event: string
    carried: { aid: string; carried: string }[]
    gathered?: AutomationRunLine['gathered']
  },
  i: number
): AutomationRunLine => {
  const done = r.carried.filter(c => c.carried === 'done').map(c => c.aid)
  const skipped = r.carried
    .filter(c => c.carried !== 'done')
    .map(c => ({ aid: c.aid, why: c.carried }))
  return {
    id: `${r.event}\n${i}`,
    at: r.at,
    outcome: r.carried.some(c => c.carried === 'failed')
      ? 'failed'
      : skipped.length
        ? 'skipped'
        : 'ok',
    done,
    skipped,
    ...(r.gathered?.length ? { gathered: r.gathered } : {}),
    why: null,
  }
}

// What an automation saved by `me` may name in a P2P server.
const automationPlaceOf = (s: Summary, me: string, lim: Local['display']): AutomationPlace => {
  const facts = chanFactsOf(s)
  const channels = channelsOf(s, lim)
  const of = (kind: string) => channels.filter(c => c.kind === kind).map(c => c.id)
  const text = of('text')
  const voice = of('voice')
  return {
    rules: rulesOf(s.rules),
    textChannels: text,
    voiceChannels: voice,
    categories: Object.keys(s.categories ?? {}),
    roles: Object.fromEntries(Object.entries(s.roles).map(([id, r]) => [id, r.bits])),
    ownerBits: permsOf(s, me),
    views: [...text, ...voice].filter(ch => canView(facts, me, ch)),
  }
}

const p2pRow = ({ doc, author }: Held<AutoDoc>): AutomationRow => ({
  id: doc.id,
  name: typeof doc.body.name === 'string' ? doc.body.name : '',
  enabled: doc.body.enabled !== false,
  kit:
    typeof doc.body.kit === 'object' &&
    doc.body.kit !== null &&
    typeof (doc.body.kit as { kit?: unknown }).kit === 'string'
      ? (doc.body.kit as { kit: string }).kit
      : null,
  body: doc.body,
  status: 'ok',
  statusDetail: null,
  owner: author,
  runs: null,
  lastRunAt: null,
  locked: lockedDoc(doc),
})

// A fresh automation id, as `auto` docs name one.
const freshId = () => b64u(randomBytes(12))

export const p2pAutomations = (host: P2pAutomationHost, room: string): AutomationSource => {
  const held = async () => {
    await ready()
    return (await host.docs.roomDocs(room)).autos
  }
  const list = async (): Promise<AutomationState> => ({
    paused: autoPaused(host.sumOf(room).autoState),
    version: null,
    automations: (await held()).map(p2pRow),
    roleMemory: await host.memory.memorySetter(room),
  })
  const managed = () => {
    const s = host.sumOf(room)
    if (!managesAutomationsIn(s, host.me)) throw new Error(NOT_MANAGER)
    return s
  }
  const existing = async (id: string) => {
    const doc = (await held()).find(a => a.doc.id === id)
    if (!doc) throw new Error(NO_AUTOMATION)
    return doc
  }
  // Only an owner changes a locked automation, or locks one.
  const mayChange = (s: Summary, ...bodies: Record<string, unknown>[]) => {
    if (!isOwner(s, host.me) && bodies.some(body => isLocked(body) || safetyRule(body)))
      throw new Error(LOCKED)
  }
  const post = async (s: Summary, doc: Record<string, unknown>) => {
    if (!docFits(doc)) return [{ path: '', reason: 'too_big' }]
    const ch = docChannel(s, host.local.display)
    if (!ch) throw new Error(NO_DOC_CHANNEL)
    await host.postDoc(room, 'auto', ch, doc)
    return []
  }
  // Checks `body` as the shared rules do for the caller and posts it under `id`: the caller is its
  // author from then on.
  const save = async (id: string, body: Record<string, unknown>): Promise<AutomationSaved> => {
    const s = managed()
    const checked = checkSave(body, automationPlaceOf(s, host.me, host.local.display))
    if ('problems' in checked) return checked
    if (Array.isArray(checked.ok.actions)) {
      for (const [i, action] of checked.ok.actions.entries()) {
        if (!isRecord(action) || action.type !== 'webhook_out') continue
        const hook = typeof action.hook === 'string' && outHookOf(s.hooksOut[action.hook])
        if (!hook || !hook.events.includes('automation.action'))
          return { problems: [{ path: `actions.${i}.hook`, reason: 'missing' }] }
      }
    }
    const others = (await held()).filter(h => h.doc.id !== id).map(h => h.doc.body)
    if (!withinCounterLimit([...others, checked.ok]))
      return { problems: [{ path: 'actions', reason: 'too_many' }] }
    const big = await post(s, { id, v: 1, body: checked.ok })
    if (big.length) return { problems: big }
    return { ok: p2pRow(await existing(id)) }
  }
  return {
    list,
    create: async body => {
      mayChange(managed(), body)
      return save(freshId(), body)
    },
    update: async (id, body) => {
      const was = await existing(id)
      mayChange(managed(), was.doc.body, body)
      return save(id, body)
    },
    setEnabled: async (id, enabled) => {
      const was = await existing(id)
      mayChange(managed(), was.doc.body)
      return save(id, { ...was.doc.body, enabled })
    },
    remove: async id => {
      const was = await existing(id)
      const s = managed()
      mayChange(s, was.doc.body)
      if (needsProblems(was.doc.body, automationPlaceOf(s, host.me, host.local.display)).length)
        throw new Error(NEEDS_TEXT)
      await post(s, { id, v: 1, gone: true })
    },
    takeover: async id => {
      const was = await existing(id)
      mayChange(managed(), was.doc.body)
      return save(id, was.doc.body)
    },
    paused: async () => autoPaused(host.sumOf(room).autoState),
    setPaused: async paused => {
      managed()
      await host.emitter.setAutomationsPaused(room, paused)
    },
    runs: async id => host.runLog.runsOf(room, id).map(p2pRun),
    setRoleMemory: async on => {
      managed()
      await host.emitter.setRoleMemory(room, on)
    },
    postPanel: async id => {
      managed()
      await host.presses.postPanel(room, id)
    },
    tryIt: async (body, event) => {
      const s = managed()
      await ready()
      const checked = checkSave(body, automationPlaceOf(s, host.me, host.local.display))
      if ('problems' in checked) return checked
      const { verdict, actions } = await host.tryDoc(room, checked.ok, event)
      const { fires, trigger, conditions } = verdict
      return { ok: { fires, trigger, conditions, actions } }
    },
  }
}

// A member's own way in: where they stand, agreeing to the rules and answering the questions.
// Hosted servers keep it on the instance; on a P2P server the device keeps it and the members who
// let people in act on it.
export interface MyJoining {
  application?: Application
  guide?: import('./server_onboarding').GuideProgress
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
  answer(answers: Record<string, string[]>, application?: Application): Promise<MyJoining>
  check(): Promise<MyJoining>
}

export interface HostedJoinApi {
  serverOnboarding(name: string): Promise<ServerOnboarding>
  agreeServerRules(name: string, version: number): Promise<MyOnboarding>
  answerServerOnboarding(
    name: string,
    answers: Record<string, string[]>,
    application?: Application
  ): Promise<MyOnboarding>
  checkServerOnboarding(name: string): Promise<MyOnboarding>
}

const hostedJoining = (o: MyOnboarding): MyJoining => ({
  guide: {
    mode: o.mode ?? 'all',
    picked: (o.picked ?? []).map(String),
    todos: o.todos ?? [],
    welcomeDue: o.welcome_due === true,
  },
  state: o.state,
  missing: o.missing,
  rulesVersion: o.rules_version,
  rulesDue: o.rules_due,
  answers: o.answers,
  application: o.application,
})

const IN: MyJoining = { state: 'in', missing: [], rulesVersion: null, rulesDue: null, answers: {} }

export const hostedJoinSteps = (api: HostedJoinApi, server: string): JoinSteps => ({
  mine: async () => {
    const me = (await api.serverOnboarding(server)).me
    return me ? hostedJoining(me) : IN
  },
  agree: async version => hostedJoining(await api.agreeServerRules(server, version)),
  answer: async (answers, application) =>
    hostedJoining(await api.answerServerOnboarding(server, answers, application)),
  check: async () => hostedJoining(await api.checkServerOnboarding(server)),
})

// What the P2P adapter needs of a device's P2P servers.
export interface P2pJoinHost {
  readonly admission: {
    myAdmission(room: string): Promise<{
      application?: Application
      state: 'in' | 'pending' | 'held'
      missing: Record<string, unknown>[]
      rulesVersion: number | null
      rulesDue: number | null
      answers: Record<string, string[]>
    }>
    answer(
      room: string,
      v: number | null,
      answers: Record<string, string[]> | null,
      application?: Application
    ): Promise<boolean>
  }
}

export const p2pJoinSteps = (host: P2pJoinHost, room: string): JoinSteps => {
  const mine = () => host.admission.myAdmission(room)
  return {
    mine,
    agree: async version => {
      await host.admission.answer(room, version, null)
      return mine()
    },
    answer: async (answers, application) => {
      await host.admission.answer(room, null, answers, application)
      return mine()
    },
    check: async () => {
      const now = await mine()
      if (now.state === 'pending') await host.admission.answer(room, now.rulesVersion, null)
      return mine()
    },
  }
}

// The members of a server who wait to be let in, as its moderators see and act on them.
export interface WaitingMember {
  application?: Application
  // The username on a hosted server, the identity key on a P2P one.
  id: string
  // The name shown for them.
  name: string
  state: 'pending' | 'held'
  quarantined?: boolean
  joinedAt: number | null
  missing: string[]
  answers: Record<string, string[]>
}

export interface WaitingList {
  list(): Promise<WaitingMember[]>
  letIn(id: string, anyway: boolean): Promise<void>
  restore?(id: string): Promise<void>
  // Exclusive join time in milliseconds on both sides.
  letInAll(before: number): Promise<number>
  hold(id: string, reason?: string): Promise<void>
}

export interface HostedWaitingApi {
  waitingMembers(
    name: string,
    cursor?: string
  ): Promise<{ items: ApiWaiting[]; next: string | null }>
  letIn(name: string, username: string, anyway: boolean): Promise<unknown>
  restore(name: string, username: string): Promise<unknown>
  letInAll(name: string, before: number): Promise<{ count: number }>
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
          quarantined: w.quarantined,
          joinedAt: w.joined_at * 1000,
          missing: kindsOf(w.missing),
          answers: w.answers,
          ...(Object.keys(w.application).length ? { application: w.application } : {}),
        })
      cursor = page.next ?? undefined
    } while (cursor)
    return out
  },
  letInAll: async before => (await api.letInAll(server, Math.floor(before / 1000))).count,
  restore: async id => {
    await api.restore(server, id)
  },
  letIn: async (id, anyway) => {
    await api.letIn(server, id, anyway)
  },
  hold: async (id, reason) => {
    await api.sendToWaitingRoom(server, id, reason)
  },
})

export interface P2pWaitingHost {
  readonly admission: {
    waitingList(room: string): Promise<
      {
        ik: string
        application?: Application
        state: 'pending' | 'held'
        joinedAt: number | null
        missing: string[]
        answers: Record<string, string[]>
      }[]
    >
    letIn(room: string, ik: string): Promise<void>
    restore(room: string, ik: string): Promise<void>
    letInAll(room: string, before: number): Promise<number>
    holdMember(room: string, ik: string, reason?: string): Promise<void>
  }
}

// On a P2P server a moderator's Let in always lets in: the role is all a device can give.
export const p2pWaiting = (
  host: P2pWaitingHost,
  room: string,
  nameOf: (ik: string) => string = ik => ik
): WaitingList => ({
  list: async () =>
    (await host.admission.waitingList(room)).map(({ ik, ...row }) => ({
      id: ik,
      name: nameOf(ik),
      ...row,
    })),
  letIn: id => host.admission.letIn(room, id),
  restore: id => host.admission.restore(room, id),
  letInAll: before => host.admission.letInAll(room, before),
  hold: (id, reason) => host.admission.holdMember(room, id, reason),
})
