// The onboarding and automation rules shared with the server (`crates/automation`), in their own
// module (`crates/automation-wasm`) that a device loads when it first needs them.
import { builtModule, rulesBase } from './perms_load'
import type { Rank } from './perms'
import { arr, bool, choice, type Infer, jsonObject, jsonOr, obj, opt, str } from './schema'

export const AUTOMATION_MODULE = 'rchat_automation_wasm'
export const NO_AUTOMATIONS = 'Automations unavailable on this device'

interface OpCapHandle {
  take(member: string, panel: string, now: number): boolean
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
  automation_validate_p2p(body: string, rules: number): string
  automation_collapse(posts: string): string
  automation_keywords_find(text: string, list: string, allow: string): number | undefined
  automation_regex_check(pattern: string): string | undefined
  automation_links(text: string): string
  automation_render(text: string, vars: string): string
  automation_missing(config: string, facts: string): string | undefined
  automation_press(input: string): string
  OpCap: new () => OpCapHandle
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
  target: { rank: Rank }
  role?: Rank
}

// Whether a member's device carries out a doc's action on a member: the doc's author and the
// runner each hold the needed bits and outrank the target and, for a role change, the role.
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
      target: { rank: storedRank(target.rank) },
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

export interface TemplateVars {
  name: string
  display: string
  values: Record<string, string>
  ping: boolean
}

// A template with its values put in as inert text.
export const renderTemplate = (text: string, vars: TemplateVars) =>
  rules().automation_render(text, JSON.stringify(vars))

// What a member still has to do before they are let in, or null when the config or the facts
// can't be read.
export const missing = (config: unknown, facts: unknown): Record<string, unknown>[] | null =>
  jsonOr(
    rules().automation_missing(JSON.stringify(config), JSON.stringify(facts)) ?? null,
    arr(jsonObject),
    null
  )

// What a press on a panel's button (`role`) or a pick in its menu (`values`) changes.
export const pressChange = (input: {
  mode: PanelMode
  held: string[]
  panel: string[]
  role?: string
  values?: string[]
  picked?: boolean
}): Change => jsonOr(rules().automation_press(JSON.stringify(input)), change, noChange())
