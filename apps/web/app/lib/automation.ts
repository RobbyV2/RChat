// The onboarding and automation rules shared with the server (`crates/automation`), in their own
// module (`crates/automation-wasm`) that a device loads when it first needs them.
import { builtModule, rulesBase } from './perms_load'
import type { Rank } from './perms'
import {
  arr,
  bool,
  choice,
  type Infer,
  jsonObject,
  jsonOr,
  nullable,
  num,
  obj,
  opt,
  record,
  str,
  union,
  anything,
} from './schema'

export const AUTOMATION_MODULE = 'rchat_automation_wasm'
export const NO_AUTOMATIONS = 'Automations unavailable on this device'

interface OpCapHandle {
  take(member: string, panel: string, now: number): boolean
}

interface DetectorsHandle {
  observe(scope: string, event: string): void
  join_rates(scope: string, at: number, bodies: string): string
  fires(scope: string, input: string): string
}

interface GuardsHandle {
  len(): number
  verdict(input: string): string
  free(): void
}

export interface AutomationModule {
  automation_may_run(run: string): boolean
  automation_self_service(
    roleBits: number,
    mayGive: boolean,
    giverBits: number,
    rules: number
  ): string | undefined
  automation_topo_order(events: string): string
  automation_apply_want(input: string): string
  automation_latest_press(presses: string): string | undefined
  automation_counters(presses: string, cause: string): boolean
  automation_stable(presses: string, now: number): boolean
  automation_validate(body: string): string
  automation_validate_p2p(body: string, rules: number): string
  automation_p2p_limits(): string
  automation_collapse(posts: string): string
  automation_keywords_find(text: string, list: string, allow: string): number | undefined
  automation_regex_check(pattern: string): string | undefined
  automation_links(text: string): string
  automation_undo_owners(touches: string): string
  automation_render(text: string, vars: string): string
  automation_render_spans(text: string, vars: string): string
  automation_missing(config: string, facts: string): string | undefined
  automation_press(input: string): string
  automation_onboarding_part(part: string, body: string): string
  automation_onboarding_assemble(parts: string): string
  automation_onboarding_split(config: string): string | undefined
  automation_onboarding_validate_p2p(config: string, server: string): string
  automation_onboarding_rules_changed(before: string, after: string): boolean
  automation_onboarding_answers(config: string, answers: string): string
  automation_onboarding_application(config: string, application: string): string
  automation_onboarding_rules_due(config: string, facts: string): number | undefined
  automation_check_save(body: string, place: string): string
  automation_check_needs(body: string, place: string): string
  automation_channel_refs(body: string): string
  automation_map_roles(body: string, roles: string): string | undefined
  automation_component_press(input: string): string
  automation_command_args(input: string): string
  automation_post_components(input: string): string
  automation_moderation(input: string): string
  automation_card(input: string): string
  automation_gather(
    made: number,
    known: boolean,
    previous: string,
    count: number,
    item: string,
    max: number
  ): string
  automation_command_role(input: string): string | undefined
  automation_dry_run(input: string): string
  automation_presets(): string
  automation_schedule_next(
    schedule: string,
    offsets: ZoneOffsets,
    after: number
  ): number | undefined
  automation_schedule_owed(
    schedule: string,
    offsets: ZoneOffsets,
    since: number,
    now: number
  ): number | undefined
  OpCap: new () => OpCapHandle
  Detectors: new () => DetectorsHandle
  CounterHistory: new (docs: string, rules: number) => CounterHistoryHandle
  automation_level(xp: number): number
  automation_leaderboard(input: string): string
  automation_staff_windows(rows: string, fresh: string): string
  automation_quarantines(rows: string, member_role: string): string
  automation_giveaway_draw(input: string): string
  Guards: new (input: string) => GuardsHandle
}

let mod: AutomationModule | null = null
let loading: Promise<void> | null = null

// Resolves once the rules are loaded. A failed load rejects, and a later call tries again.
export const ready = (
  load: () => Promise<AutomationModule> = builtModule<AutomationModule>(
    rulesBase(),
    AUTOMATION_MODULE
  )
): Promise<void> =>
  (loading ??= load().then(
    loadedModule => {
      mod = loadedModule
    },
    (e: unknown) => {
      loading = null
      throw e
    }
  ))

export const loaded = () => mod !== null

export const unload = () => {
  mod = null
  loading = null
}

const rules = (): AutomationModule => {
  if (!mod) throw new Error(NO_AUTOMATIONS)
  return mod
}

// Bits are P2P wire bits of the rules version the caller names.
export interface Standing {
  bits: number
  rank: Rank
}

export interface P2pRun {
  rules: number
  needs: number
  author: Standing
  runner: Standing
  // None for an action on the server or a channel.
  target?: { rank: Rank }
  role?: Rank
}

// Whether a member's device carries out a doc's action on a member, or with no target on the
// server or a channel: the doc's author and the runner each hold the needed bits and outrank the
// target and, for a role change, the role.
const storedRank = ({ tier, pos, tie }: Rank) => ({
  tier,
  pos,
  tie: typeof tie === 'string' ? tie : undefined,
})
const stored = ({ bits, rank }: Standing) => ({ bits, rank: storedRank(rank) })

export const mayRun = ({ rules: version, needs, author, runner, target, role }: P2pRun) =>
  rules().automation_may_run(
    JSON.stringify({
      rules: version,
      needs,
      author: stored(author),
      runner: stored(runner),
      ...(target ? { target: { rank: storedRank(target.rank) } } : {}),
      role: role && storedRank(role),
    })
  )

export type GrantRefusal = 'gives_permissions' | 'owner_cant_grant'

// Why a role can't be given by a press, an answer or an auto-role, or null when it can.
export const selfService = (
  roleBits: number,
  mayGive: boolean,
  giverBits: number,
  version: number
): GrantRefusal | null =>
  (rules().automation_self_service(roleBits, mayGive, giverBits, version) as
    GrantRefusal | undefined) ?? null

export interface CausalEvent {
  id: string
  deps: string[]
}

const ids = arr(str())

const causal = (events: CausalEvent[]) =>
  JSON.stringify(events.map(({ id, deps }) => ({ id, deps })))

// The deterministic topological order of the events held: the smallest id among the ready
// events at each step. Dependencies on events not held are ignored.
export const topoOrder = (events: CausalEvent[]): string[] =>
  jsonOr(rules().automation_topo_order(causal(events)), ids, [])

export type Want = 'on' | 'off' | string[]

export type PanelMode =
  | { kind: 'toggle' | 'unique' | 'verify' | 'drop' | 'reversed' | 'binding' }
  | { kind: 'limit'; n: number }

const change = obj({
  add: arr(str()),
  remove: arr(str()),
  refused: opt(
    choice('not_in_panel', 'too_many', 'limit', 'binding', 'gives_permissions', 'owner_cant_grant')
  ),
  record: opt(bool),
})
export type Change = Infer<typeof change>
const noChange = (): Change => ({ add: [], remove: [] })

// The change that brings what a member holds to what a press wants, within what the panel's
// buttons and menus can do in its mode.
export const applyWant = (
  want: Want,
  held: string[],
  panel: string[],
  role: string,
  mode: PanelMode
): Change =>
  jsonOr(
    rules().automation_apply_want(JSON.stringify({ mode, want, held, panel, role })),
    change,
    noChange()
  )

const pressedShape = obj({
  pressed: obj({
    kind: choice('roles', 'run', 'client', 'missing'),
    change: opt(change),
    panel: opt(arr(str())),
    role: opt(str()),
    values: opt(arr(str())),
  }),
  want: opt(nullable(union(choice('on', 'off'), arr(str())))),
})
export type ComponentPress = Infer<typeof pressedShape>
const MISSING_PRESS: ComponentPress = { pressed: { kind: 'missing' } }

// What a press on component `cid` of the post that action `aid` of automation `body` made comes
// to for a member who holds `held`: the roles it gives and takes, with the want a P2P press
// carries; automations it runs, with the options picked; a link or jump; or nothing it offers.
const commandArgsShape = union(obj({ ok: record(str()) }), obj({ arg: str(), text: str() }))
export type CommandArgs = { ok: Record<string, string> } | { arg: string; text: string }

// The arguments a run of the command of doc `body` gives, as the shared rules check them.
export const commandArgs = (body: unknown, args: Record<string, string>): CommandArgs =>
  jsonOr(rules().automation_command_args(JSON.stringify({ body, args })), commandArgsShape, {
    arg: '',
    text: 'Not a command',
  })

// The text of a log or alert card for `event`, in channel `channel` (its name), without the
// message's text: P2P cards never carry it.
export const card = (event: AutoEvent, channel: string | null) =>
  rules().automation_card(JSON.stringify({ event, channel }))

export const moderationComponents = (event: AutoEvent): unknown[][] =>
  jsonOr(rules().automation_moderation(JSON.stringify(event)), arr(arr(anything)), [])

const gatheredShape = obj({ summary: bool, ids: num(), text: str() })

export function gatherCard(
  made: number,
  known: boolean,
  previous: string,
  count: number,
  item: string,
  max: number
) {
  const result = jsonOr(
    rules().automation_gather(made, known, previous, count, item, max),
    gatheredShape,
    null
  )
  if (!result) throw new Error(NO_AUTOMATIONS)
  return result
}

// The components the posts of action `aid` of doc `body` carry: a message's own, or its role
// panel's, as raw rows the client reads with `componentsOf`.
export const postComponents = (body: unknown, aid: string): unknown =>
  jsonOr(rules().automation_post_components(JSON.stringify({ body, aid })), arr(arr(anything)), [])

// The role the command run of doc `body` picked through its choice `arg`; null for none.
export const commandRole = (body: unknown, arg: string, args: Record<string, string>) =>
  rules().automation_command_role(JSON.stringify({ body, arg, args })) ?? null

export const componentPress = (
  body: unknown,
  aid: string,
  cid: string,
  values: string[],
  held: string[]
): ComponentPress =>
  jsonOr(
    rules().automation_component_press(JSON.stringify({ body, aid, cid, values, held })),
    pressedShape,
    MISSING_PRESS
  )

export interface CausalPress extends CausalEvent {
  want: Want
  at: number
}

const pressed = (presses: CausalPress[]) =>
  JSON.stringify(presses.map(({ id, deps, want, at }) => ({ id, deps, want, at })))

// The id of the latest press in the deterministic causal order.
export const latestPressId = (presses: CausalPress[]): string | null =>
  rules().automation_latest_press(pressed(presses)) ?? null

// Whether a role op caused by press `cause` makes a runner reconcile: only when it knows that
// press and a later one.
export const counters = (presses: CausalPress[], cause: string) =>
  rules().automation_counters(pressed(presses), cause)

// Whether the latest press has been the latest for long enough to act on.
export const stable = (presses: CausalPress[], now: number) =>
  rules().automation_stable(pressed(presses), now)

// The role ops a runner made for each member and panel in the last hour.
export const opCap = () => {
  const cap = new (rules().OpCap)()
  return { take: (member: string, panel: string, now: number) => cap.take(member, panel, now) }
}

const problem = obj({ path: str(), reason: str() })
export type Problem = { path: string; reason: string }
const checked = obj({ ok: opt(jsonObject), problems: opt(arr(problem)) })
const UNREAD: Problem[] = [{ path: '', reason: 'missing' }]

// An automation doc's body as a P2P server under `version` reads it, or what is wrong with it.
export const validateP2p = (
  body: unknown,
  version: number
): { ok: Record<string, unknown> } | { problems: Problem[] } => {
  const out = jsonOr(rules().automation_validate_p2p(JSON.stringify(body), version), checked, null)
  return out?.ok ? { ok: out.ok } : { problems: out?.problems ?? UNREAD }
}

// An automation as a hosted server checks it under the default limits, or what is wrong with it.
// Channels, roles and the owner's permissions are the server's to check.
export const validateHosted = (
  body: unknown
): { ok: Record<string, unknown> } | { problems: Problem[] } => {
  const out = jsonOr(rules().automation_validate(JSON.stringify(body)), checked, null)
  return out?.ok ? { ok: out.ok } : { problems: out?.problems ?? UNREAD }
}

export interface SlotPost {
  id: string
  author: string
  pos: number
  slot?: string
  via?: string
}

// The ids of the posts shown after slot collapse, and of those labelled as an automation's.
const collapsed = obj({ shown: arr(str()), labelled: arr(str()) })

export const collapseSlots = (posts: (SlotPost & { valid: boolean })[]) =>
  jsonOr(
    rules().automation_collapse(
      JSON.stringify(
        posts.map(({ id, author, pos, slot, via, valid }) => ({
          id,
          author,
          pos,
          slot,
          via,
          valid,
        }))
      )
    ),
    collapsed,
    { shown: posts.map(p => p.id), labelled: [] }
  )

// The index of the first entry of `list` that matches `text` outside the allow list.
export const keywordHit = (text: string, list: string[], allow: string[]): number | null =>
  rules().automation_keywords_find(text, JSON.stringify(list), JSON.stringify(allow)) ?? null

export const regexProblem = (pattern: string): string | null =>
  rules().automation_regex_check(pattern) ?? null

const found = arr(obj({ url: str(), host: str(), invite: bool }))
export type FoundLink = { url: string; host: string; invite: boolean }

export const linksIn = (text: string): FoundLink[] =>
  jsonOr(rules().automation_links(text), found, [])

// An object a timed change owns until its undo (`crates/automation` `undo::Object`).
export type UndoObject =
  | { kind: 'ban'; server: string; user: string }
  | { kind: 'lock'; channel: string }
  | { kind: 'slow'; channel: string }
  | { kind: 'role'; server: string; user: string; role: string }

// One change of an object, in the order they took effect: a timed change names its op.
export interface UndoTouch {
  object: UndoObject
  undo?: string
}

// The ops of timed changes whose undo still owns their object: no change of it came after.
export const undoOwners = (touches: readonly UndoTouch[]): string[] =>
  jsonOr(rules().automation_undo_owners(JSON.stringify(touches)), arr(str()), [])

export interface TemplateVars {
  name: string
  display: string
  values: Record<string, string>
  ping: boolean
}

// A template with its values put in as inert text.
export const renderTemplate = (text: string, vars: TemplateVars) =>
  rules().automation_render(text, JSON.stringify(vars))

const rendered = obj({ text: str(), spans: arr(obj({ start: num(), end: num(), arg: str() })) })

// Join the same inert values that the server sends, retaining the argument offsets in
// JavaScript string units. A missing decoder never leaves unmarked text in a reply.
export function renderReplies(lines: string[], vars: TemplateVars) {
  const spans: Infer<typeof rendered>['spans'] = []
  let text = ''
  for (const line of lines) {
    const reply = jsonOr(
      rules().automation_render_spans(line, JSON.stringify(vars)),
      rendered,
      null
    )
    if (!reply) throw new Error(NO_AUTOMATIONS)
    if (text) text += '\n'
    for (const { start, end, arg } of reply.spans)
      spans.push({ start: start + text.length, end: end + text.length, arg })
    text += reply.text
  }
  return { text, spans }
}

// What a member still has to do before they are let in, or null when the config or the facts
// can't be read.
export const missing = (config: unknown, facts: unknown): Record<string, unknown>[] | null =>
  jsonOr(
    rules().automation_missing(JSON.stringify(config), JSON.stringify(facts)) ?? null,
    arr(jsonObject),
    null
  )

export type OnbAnswers = Record<string, string[]>
export type OnbApplication = Record<string, string>

const answersRead = obj({ ok: opt(record(arr(str()))), problems: opt(arr(problem)) })
const applicationRead = obj({ ok: opt(record(str())), problems: opt(arr(problem)) })

// A member's picks as the config takes them (known choices only, in the config's order), or what
// is wrong with them.
export const checkAnswers = (
  config: unknown,
  answers: OnbAnswers
): { ok: OnbAnswers } | { problems: Problem[] } => {
  const out = jsonOr(
    rules().automation_onboarding_answers(JSON.stringify(config), JSON.stringify(answers)),
    answersRead,
    null
  )
  return out?.ok ? { ok: out.ok } : { problems: out?.problems ?? UNREAD }
}

export const checkApplication = (
  config: unknown,
  application: OnbApplication
): { ok: OnbApplication } | { problems: Problem[] } => {
  const out = jsonOr(
    rules().automation_onboarding_application(JSON.stringify(config), JSON.stringify(application)),
    applicationRead,
    null
  )
  return out?.ok ? { ok: out.ok } : { problems: out?.problems ?? UNREAD }
}

// The rules version a member is asked to agree to by banner, or null when they aren't behind it.
export const rulesDue = (config: unknown, facts: unknown): number | null =>
  rules().automation_onboarding_rules_due(JSON.stringify(config), JSON.stringify(facts)) ?? null

// What a press on a panel's button (`role`) or a pick in its menu (`values`) changes.
export const pressChange = (input: {
  mode: PanelMode
  held: string[]
  panel: string[]
  role?: string
  values?: string[]
  picked?: boolean
}): Change => jsonOr(rules().automation_press(JSON.stringify(input)), change, noChange())

export type OnbPart = 'requirements' | 'rules' | 'questions' | 'welcome'
export const ONB_PARTS: readonly OnbPart[] = ['requirements', 'rules', 'questions', 'welcome']

const partRead = obj({ ok: opt(jsonObject), problems: opt(arr(problem)) })

// One part of a P2P server's onboarding read on its own: its body normalized, or what is wrong
// with it. Unknown fields are ignored; a known field that can't be read refuses the part.
export const onboardingPart = (
  part: OnbPart,
  body: unknown
): { ok: Record<string, unknown> } | { problems: Problem[] } => {
  const out = jsonOr(rules().automation_onboarding_part(part, JSON.stringify(body)), partRead, null)
  return out?.ok ? { ok: out.ok } : { problems: out?.problems ?? UNREAD }
}

// The onboarding config of a P2P server from the bodies of its parts. A part that can't be read
// keeps the defaults.
export const assembleOnboarding = (
  parts: Partial<Record<OnbPart, unknown>>
): Record<string, unknown> =>
  jsonOr(rules().automation_onboarding_assemble(JSON.stringify(parts)), jsonObject, {})

const split = obj({
  requirements: jsonObject,
  rules: jsonObject,
  questions: jsonObject,
  welcome: jsonObject,
})

// The bodies of a config's parts, normalized, as a P2P server posts them; null when the config
// can't be read.
export const splitOnboarding = (config: unknown): Record<OnbPart, Record<string, unknown>> | null =>
  jsonOr(rules().automation_onboarding_split(JSON.stringify(config)) ?? null, split, null)

// What a P2P server's config may name. Bits are wire bits of `rules`.
export interface OnboardingServer {
  rules: number
  textChannels: string[]
  roles: Record<string, number>
  ownerBits: number
  views: string[]
}

// What is wrong with a config a member of a P2P server saves.
export const validateOnboardingP2p = (config: unknown, server: OnboardingServer): Problem[] =>
  jsonOr(
    rules().automation_onboarding_validate_p2p(
      JSON.stringify(config),
      JSON.stringify({
        rules: server.rules,
        text_channels: server.textChannels,
        roles: server.roles,
        owner_bits: server.ownerBits,
        views: server.views,
      })
    ),
    arr(problem),
    UNREAD
  )

// Whether the normalized rule list changed, which bumps the rules version.
export const rulesChanged = (before: unknown, after: unknown) =>
  rules().automation_onboarding_rules_changed(JSON.stringify(before), JSON.stringify(after))

// The caps of a P2P server's docs and the timings its runners keep, as the shared rules hold
// them. `LOCAL.automation` carries the same values.
export const p2pLimits = (): Record<string, unknown> =>
  jsonOr(rules().automation_p2p_limits(), jsonObject, {})

// What an automation saved in a server may name: its channels and categories, its roles other
// than @everyone with their bits, and the bits and the viewable channels of the member saving it.
// Bits are wire bits of `rules` on a P2P server and hosted bits otherwise.
export interface AutomationPlace {
  // The P2P rules version, or null for a hosted server.
  rules: number | null
  textChannels: string[]
  voiceChannels: string[]
  categories: string[]
  roles: Record<string, number>
  ownerBits: number
  views: string[]
}

// What a save checks on either side: the limits and the P2P rules, every channel and role the
// automation names, and that the member saving it holds what each action needs. The automation
// as it is saved, or what is wrong with it.
const placeJson = (place: AutomationPlace) =>
  JSON.stringify({
    rules: place.rules,
    text_channels: place.textChannels,
    voice_channels: place.voiceChannels,
    categories: place.categories,
    roles: place.roles,
    owner_bits: place.ownerBits,
    views: place.views,
  })

export const checkSave = (
  body: unknown,
  place: AutomationPlace
): { ok: Record<string, unknown> } | { problems: Problem[] } => {
  const out = jsonOr(
    rules().automation_check_save(JSON.stringify(body), placeJson(place)),
    checked,
    null
  )
  return out?.ok ? { ok: out.ok } : { problems: out?.problems ?? UNREAD }
}

// The actions of an automation whose needs the member saving it in `place` doesn't hold.
export const needsProblems = (body: unknown, place: AutomationPlace): Problem[] =>
  jsonOr(
    rules().automation_check_needs(JSON.stringify(body), placeJson(place)),
    arr(problem),
    UNREAD
  )

export const automationChannelRefs = (body: unknown): string[] =>
  jsonOr(rules().automation_channel_refs(JSON.stringify(body)), ids, [])

// An automation with the roles it names as `roles` maps them (a room upgrade's carried roles):
// a list drops a role that isn't mapped, and null when it names one on its own that isn't, or a
// list loses every role it had.
export const mapAutomationRoles = (
  body: unknown,
  roles: Record<string, string>
): Record<string, unknown> | null =>
  jsonOr(
    rules().automation_map_roles(JSON.stringify(body), JSON.stringify(roles)) ?? null,
    jsonObject,
    null
  )

// One event as automations read it on either side (`eval::Event` of the shared rules). Ids are
// text on a P2P server; member bits are wire bits of the rules version given to `fires`.
export interface AutoMember {
  name: string
  display?: string
  roles?: string[]
  bits?: number
  created_at?: number
  joined_at?: number
  gate?: number
}

export type AutoAuthor =
  { kind: 'member' } | { kind: 'webhook' } | { kind: 'automation'; id: string } | { kind: 'guest' }

export interface AutoContent {
  // Absent when the text is not known; `encrypted` when it can't be read.
  text?: string
  encrypted?: boolean
  mentions?: string[]
  attachments?: number
  poll?: boolean
  reply?: boolean
  thread?: boolean
  reactions?: Record<string, number>
}

export interface AutoEvent {
  kind: string
  // Unix seconds.
  at: number
  channel?: string
  category?: string
  member?: AutoMember
  author?: AutoAuthor
  message?: string
  content?: AutoContent
  emoji?: string
  role?: string
  by?: string
  kicked?: boolean
  banned?: boolean
  via?: string
  action?: string
  // Staff-safety trigger history by action name, in Unix seconds.
  staff_actions?: Record<string, number[]>
  reason?: string
  joins?: { count: number; seconds: number }
  cause?: string[]
  // Counter events carry the named counter and its resulting value.
  counter?: string
  counter_value?: number
  counter_before?: number
  component?: string
  values?: string[]
  // The command run, and its arguments by name.
  command?: string
  args?: Record<string, string>
  // How the arguments read in templates (`{args.<name>}`): members and channels by name. Kept on
  // this device; the shared rules don't read it.
  argsShown?: Record<string, string>
}

const verdict = obj({
  fires: bool,
  trigger: bool,
  chain: bool,
  conditions: arr(obj({ type: str(), met: choice('yes', 'no', 'unread') })),
})
export type Verdict = Infer<typeof verdict>
const NO_FIRE: Verdict = { fires: false, trigger: false, chain: false, conditions: [] }

const rated = arr(obj({ key: str(), event: jsonObject }))

interface CounterHistoryHandle {
  derive(facts: string, fresh: string, now: number): string
  free(): void
}

const staffWindow = obj({
  id: str(),
  by: str(),
  at: num(),
  action: str(),
  staff_actions: record(arr(num())),
})
export const staffWindows = (rows: unknown[], fresh: string[]) =>
  jsonOr(
    rules().automation_staff_windows(JSON.stringify(rows), JSON.stringify(fresh)),
    arr(staffWindow),
    []
  )
const snapshot = obj({ roles: arr(str()), admin: nullable(obj({ bits: num(), adm: bool })) })
export const quarantineSnapshots = (
  rows: unknown[],
  memberRole: string
): Record<string, Infer<typeof snapshot>> =>
  jsonOr(rules().automation_quarantines(JSON.stringify(rows), memberRole), record(snapshot), {})

const giveawayResult = arr(str())
export const giveawayDraw = (input: {
  entries: string[]
  n: number
  seed: string
  past?: string[]
}): string[] => jsonOr(rules().automation_giveaway_draw(JSON.stringify(input)), giveawayResult, [])

export const levelOf = (xp: number) => rules().automation_level(xp)

export const rankMembers = (input: {
  counter: string
  values: CounterValues
  me: string
  admitted: string[]
  hidden: string[]
  cursor: string | null
}) => rules().automation_leaderboard(JSON.stringify(input))

const counterValues = arr(obj({ name: str(), target: str(), value: num() }))
export type CounterValues = Infer<typeof counterValues>
const projection = obj({
  values: counterValues,
  changes: arr(obj({ key: str(), source: str(), event: jsonObject })),
  before: record(counterValues),
})
const NO_COUNTERS: Infer<typeof projection> = { values: [], changes: [], before: {} }

export const counterHistory = (docs: { id: string; body: unknown }[], version: number) => {
  const history = new (rules().CounterHistory)(JSON.stringify(docs), version)
  return {
    derive: (facts: { key: string; event: AutoEvent }[], fresh: string[], now: number) => {
      const result = jsonOr(
        history.derive(JSON.stringify(facts), JSON.stringify(fresh), now),
        projection,
        NO_COUNTERS
      )
      return {
        ...result,
        changes: result.changes.map(c => ({ ...c, event: c.event as unknown as AutoEvent })),
      }
    },
    free: () => history.free(),
  }
}

export interface FireInput {
  id: string
  body: unknown
  // The P2P rules version, or null for a hosted server's automation.
  rules: number | null
  event: AutoEvent
  // Random numbers below 100, drawn by the caller, for `chance` conditions in order.
  draws: number[]
  // The day and wall-clock time of the event in the automation's time zone.
  local: { day: string; at: string } | null
  // P2P counter values known to this device, keyed by counter and target.
  counters?: { name: string; target: string; value: number }[]
}

const dryShape = obj({
  verdict,
  actions: arr(obj({ aid: str(), type: str(), after: num(), lacking: arr(str()) })),
})
export type DryRun = Infer<typeof dryShape>
const NO_DRY: DryRun = { verdict: NO_FIRE, actions: [] }

// What an automation would do on a sample event, with nothing done or kept: the verdict on
// windows of its own, and each action with the permissions its owner lacks (`ownerBits`, the
// wire bits of `rules` on P2P).
export const dryRun = (input: FireInput & { ownerBits: number }): DryRun => {
  const { ownerBits, ...fire } = input
  return jsonOr(
    rules().automation_dry_run(JSON.stringify({ ...fire, owner_bits: ownerBits })),
    dryShape,
    NO_DRY
  )
}

const presetShape = obj({
  id: str(),
  name: str(),
  summary: str(),
  offer_locked: bool,
  gated: bool,
  needs: arr(str()),
  automations: arr(jsonObject),
})
export type Preset = Infer<typeof presetShape>

// The preset gallery, in order. Channel and role ids in its automations are 0 until the builder
// fills them in.
export const presets = (): Preset[] => jsonOr(rules().automation_presets(), arr(presetShape), [])

// This device's detector windows (rate, duplicates, cooldowns, joins) and the shared evaluator
// over them. Each event is observed once, before automations are evaluated on it.
export const detectors = () => {
  const d = new (rules().Detectors)()
  return {
    observe: (scope: string, event: AutoEvent) => d.observe(scope, JSON.stringify(event)),
    joinRates: (scope: string, at: number, bodies: unknown[]) =>
      jsonOr(d.join_rates(scope, at, JSON.stringify(bodies)), rated, []).map(r => ({
        key: r.key,
        event: r.event as unknown as AutoEvent,
      })),
    fires: (scope: string, input: FireInput): Verdict =>
      jsonOr(d.fires(scope, JSON.stringify(input)), verdict, NO_FIRE),
  }
}
export type Detectors = ReturnType<typeof detectors>

const guardVerdict = obj({
  allow: bool,
  rule_message: opt(str()),
  fired: arr(
    obj({
      id: union(str(), num()),
      blocks: bool,
      queued: arr(str()),
      after_post: arr(str()),
      conditions: arr(obj({ type: str(), met: choice('yes', 'no', 'unread') })),
    })
  ),
})
export type GuardVerdict = Infer<typeof guardVerdict>
export const GUARDS_ALLOW: GuardVerdict = { allow: true, fired: [] }

// The guard docs of one server or room compiled once (`guard::verdict` of the shared rules),
// checking a message seen alone: no windows of other messages and no random draws. Docs that are
// not guards, or that the rules refuse, are left out. `free` releases the compiled rules.
export const guards = (docs: { id: string; body: unknown }[], version: number | null) => {
  const g = new (rules().Guards)(JSON.stringify({ docs, rules: version }))
  return {
    size: g.len(),
    verdict: (event: AutoEvent, local: { day: string; at: string } | null = null): GuardVerdict =>
      jsonOr(g.verdict(JSON.stringify({ event, local })), guardVerdict, GUARDS_ALLOW),
    free: () => g.free(),
  }
}
export type Guards = ReturnType<typeof guards>

const DAYS = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat'] as const
const wall = (zone: string) =>
  new Intl.DateTimeFormat('en-US', {
    timeZone: zone,
    weekday: 'short',
    hour: '2-digit',
    minute: '2-digit',
    hourCycle: 'h23',
  })

// The day and wall-clock time of unix second `at` in the IANA zone `tz`, or null for a zone this
// device doesn't know.
export const localTime = (tz: string, at: number): { day: string; at: string } | null => {
  let parts: Intl.DateTimeFormatPart[]
  try {
    parts = wall(tz).formatToParts(new Date(at * 1000))
  } catch {
    return null
  }
  const part = (type: string) => parts.find(p => p.type === type)?.value ?? ''
  const day = DAYS.find(d => d === part('weekday').toLowerCase())
  const hour = part('hour')
  const minute = part('minute')
  return day && /^\d\d$/.test(hour) && /^\d\d$/.test(minute)
    ? { day, at: `${hour}:${minute}` }
    : null
}

// What the shared rules read of a time zone: its seconds east of UTC at a unix second, or NaN
// when the device can't tell.
export interface ZoneOffsets {
  at(seconds: number): number
}

const ZONES_KEPT = 32
const zones = new Map<string, ZoneOffsets | null>()

const offsetsOf = (tz: string): ZoneOffsets | null => {
  let clock: Intl.DateTimeFormat
  try {
    clock = new Intl.DateTimeFormat('en-US', {
      timeZone: tz,
      year: 'numeric',
      month: 'numeric',
      day: 'numeric',
      hour: 'numeric',
      minute: 'numeric',
      second: 'numeric',
      hourCycle: 'h23',
    })
  } catch {
    return null
  }
  return {
    at: seconds => {
      const parts = clock.formatToParts(new Date(seconds * 1000))
      const n = (type: string) => Number(parts.find(p => p.type === type)?.value)
      const wall = Date.UTC(
        n('year'),
        n('month') - 1,
        n('day'),
        n('hour'),
        n('minute'),
        n('second')
      )
      return wall / 1000 - seconds
    },
  }
}

// The offsets of the IANA zone `tz` from this device's time zone database, or null for a zone
// it doesn't know.
export const zoneOffsets = (tz: string): ZoneOffsets | null => {
  const kept = zones.get(tz)
  if (kept !== undefined) return kept
  const made = offsetsOf(tz)
  if (zones.size >= ZONES_KEPT) zones.clear()
  zones.set(tz, made)
  return made
}

// The first slot of a schedule after unix second `after` in the zone `tz`, or null when there is
// none or this device doesn't know the zone.
export const scheduleNext = (schedule: unknown, tz: string, after: number): number | null => {
  const offsets = zoneOffsets(tz)
  if (!offsets) return null
  return rules().automation_schedule_next(JSON.stringify(schedule), offsets, after) ?? null
}

// The slot a device owes at unix second `now` for a schedule set at `since`: the latest one that
// came due after `since`, unless it is more than an hour old.
export const scheduleOwed = (
  schedule: unknown,
  tz: string,
  since: number,
  now: number
): number | null => {
  const offsets = zoneOffsets(tz)
  if (!offsets) return null
  return rules().automation_schedule_owed(JSON.stringify(schedule), offsets, since, now) ?? null
}
