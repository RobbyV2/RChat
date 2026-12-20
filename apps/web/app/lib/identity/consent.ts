import { sharedRules } from '../perms'
import { arr, bool, obj, str, type Infer } from '../schema'
import { catalog, readRule, scope, strings } from './rules'

export type ScopeDef = Infer<typeof scope>
const groups = arr(obj({ group: str(), lines: arr(scope) }))

const SHORT: Record<string, string> = {
  'servers.members.read': 'See your roles',
  'messages.send': 'Send messages',
  moderation: 'Moderate',
  'messages.read': 'Read messages',
  'servers.read': 'See channels and members',
  'servers.manage': 'Manage servers',
  calls: 'Join calls',
}

export const ADMIN_NOTE = 'Only allow this for a tool this site runs or trusts.'
export const ENCRYPTED_NOTES = ['Everyone in those chats will see it.']
export const encryptedMoveNote = (name: string) =>
  `If a channel starts sharing keys with channels you didn't pick, ${name} stops reading it until you allow it again.`
export const FINISH_ELSEWHERE = 'Finish encrypted access on one of your devices.'

export const scopeDef = (s: string) => catalog().scopes.find(d => d.scope === s)
export type ApplicationScopes = { allowed: string[]; optional: string[] }

export const isOptional = (application: ApplicationScopes, s: string) =>
  sharedRules().identity_optional(JSON.stringify(application), s)

export const defaultTicked = (s: string) => sharedRules().identity_default_ticked(s)

export const consentOrder = (asked: readonly string[], isSiteAdmin: boolean) =>
  readRule(sharedRules().identity_consent(JSON.stringify(asked), isSiteAdmin), groups)

export const normalizeTicks = (ticked: readonly string[]) =>
  readRule(sharedRules().identity_normalize(JSON.stringify(ticked)), strings)

export const initialTicks = (
  asked: readonly string[],
  application: ApplicationScopes,
  isSiteAdmin: boolean
) =>
  readRule(
    sharedRules().identity_initial(JSON.stringify(asked), JSON.stringify(application), isSiteAdmin),
    strings
  )

export const serversLock = (ticked: readonly string[]) => {
  const neededBy = readRule(
    sharedRules().identity_needs_servers(JSON.stringify(ticked)),
    strings
  ).map(s => SHORT[s])
  return { locked: neededBy.length > 0, neededBy }
}

export const toggle = (
  ticked: readonly string[],
  scope: string,
  on: boolean,
  application: ApplicationScopes
) =>
  readRule(
    sharedRules().identity_toggle(JSON.stringify(ticked), scope, on, JSON.stringify(application)),
    strings
  )

export const needsStepUp = (ticked: readonly string[]) =>
  ticked.some(s => scopeDef(s)?.stepUp === true)

export type Line = {
  scope: string
  line: string
  checkbox: boolean
  ticked: boolean
  locked: boolean
  stepUp: boolean
  note: string | null
}

export const consentLines = (
  asked: readonly string[],
  application: ApplicationScopes,
  ticked: readonly string[],
  isSiteAdmin: boolean,
  picks: readonly string[]
) => {
  const lock = serversLock(ticked)
  const note = (d: ScopeDef) => {
    if (d.scope === 'admin') return ADMIN_NOTE
    if (d.scope === 'encrypted.read') return ENCRYPTED_NOTES[0]
    if (d.scope === 'servers') return lock.locked ? `Needed by: ${lock.neededBy.join(', ')}` : null
    return catalog().perServer.includes(d.scope) && picks.length ? `In: ${picks.join(', ')}` : null
  }
  return consentOrder(asked, isSiteAdmin).map(g => ({
    group: g.group,
    warning: g.group === 'Strongest',
    lines: g.lines.map((d): Line => ({
      scope: d.scope,
      line: d.line,
      checkbox: isOptional(application, d.scope),
      ticked: ticked.includes(d.scope),
      locked: d.scope === 'servers' && lock.locked,
      stepUp: d.stepUp === true,
      note: note(d),
    })),
  }))
}

export const joinLines = (joinServers: readonly string[]) =>
  joinServers.length ? joinServers.map(s => `Join ${s} for you`) : ['Any server you could join']

export const allowLabel = (name: string) => `Allow ${name}`
export const returnLine = (host: string) => `You'll go back to ${host}`

export type ServerFact = { key: string; visibility: 'public' | 'private' | 'encrypted' }

const picks = arr(obj({ key: str(), ticked: bool, disabled: bool }))

export const defaultPicks = (servers: readonly ServerFact[]) =>
  readRule(sharedRules().identity_picks(JSON.stringify(servers)), picks)

export const cleanPicks = (servers: readonly ServerFact[], picked: readonly string[]) =>
  readRule(sharedRules().identity_picks(JSON.stringify(servers), JSON.stringify(picked)), strings)

export type Grant = {
  scopes: string[]
  servers: string[] | null
  joins: string[]
  hosts: string[]
  applicationRev: number
  revoked: boolean
}

export type Ask = {
  scopes: string[]
  servers: string[]
  joins: string[]
  host: string
  applicationRev: number
  webhook: boolean
  fromClient: boolean
}

const coverage = obj({ covers: bool, diff: obj({ added: strings, kept: strings }) })
const compare = (g: Grant | null, a: Ask) =>
  readRule(sharedRules().identity_grant(JSON.stringify(g), JSON.stringify(a)), coverage)

export const covers = (g: Grant | null, a: Ask) => compare(g, a).covers
export const diff = (g: Grant | null, a: Ask) => compare(g, a).diff

export type Seen = {
  accounts: number
  chosen: boolean
  grantCovers: boolean
  authAge: number | null
  totpOn: boolean
  sessionTwoKinds: boolean
  restricted: boolean
  webhook: boolean
}

export type Outcome =
  | { kind: 'auto' }
  | {
      kind: 'error'
      error:
        | 'login_required'
        | 'consent_required'
        | 'account_selection_required'
        | 'interaction_required'
    }
  | { kind: 'show'; reauth: boolean; pick: boolean; secondFactor: boolean }

export const decide = (
  prompt: ReadonlySet<string>,
  maxAge: number | null,
  wants2fa: boolean,
  s: Seen
): Outcome => {
  const stale = maxAge !== null && (s.authAge === null || s.authAge > maxAge)
  const reauth = prompt.has('login') || stale
  const secondFactor = wants2fa && s.totpOn && !s.sessionTwoKinds
  const pick = prompt.has('select_account') || (s.accounts > 1 && !s.chosen)
  if (prompt.has('none')) {
    if (s.accounts === 0) return { kind: 'error', error: 'login_required' }
    if (!s.chosen) return { kind: 'error', error: 'account_selection_required' }
    if (stale || secondFactor) return { kind: 'error', error: 'login_required' }
    if (s.restricted) return { kind: 'error', error: 'interaction_required' }
    if (!s.grantCovers || s.webhook) return { kind: 'error', error: 'consent_required' }
    return { kind: 'auto' }
  }
  const silent =
    !reauth &&
    !pick &&
    !secondFactor &&
    !s.restricted &&
    !s.webhook &&
    s.grantCovers &&
    !prompt.has('consent') &&
    s.accounts > 0
  return silent
    ? { kind: 'auto' }
    : { kind: 'show', reauth, pick: pick || s.accounts === 0, secondFactor }
}

export const deviceLine = (live: number, cap: number) =>
  live >= cap
    ? `You have ${live} of ${cap} encryption devices. Remove one first.`
    : `This adds an encryption device: ${live + 1} of ${cap}.`

export type GroupView = { group: string; channels: { id: number; name: string }[] }

export const pickLine = (g: GroupView) =>
  `These channels share keys: ${g.channels.map(c => `#${c.name}`).join(', ')}`

export const waitingLine = (channels: readonly string[]) =>
  channels.length ? `Waiting for members to update: ${channels.map(c => `#${c}`).join(', ')}` : null

export const canGrantHere = (c: { holdsKeys: boolean; online: boolean }): 'here' | 'elsewhere' =>
  c.holdsKeys && c.online ? 'here' : 'elsewhere'
