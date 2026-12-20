import type {
  ConnectedApplication,
  GrantActivity,
  GrantReadCount,
  GrantWrite,
  GrantWriteCount,
} from '../api/gen'
import { toggle, waitingLine } from './consent'
import { catalog } from './rules'

export const APPLICATION_KINDS = ['oauth', 'proxy'] as const
export type ApplicationKind = (typeof APPLICATION_KINDS)[number]
export const kindOk = (k: string): k is ApplicationKind =>
  (APPLICATION_KINDS as readonly string[]).includes(k)

export const capabilities = (
  scopes: readonly string[],
  servers: readonly string[],
  chats: readonly string[]
) => {
  const { scopes: SCOPES, groups: GROUPS, perServer: PER_SERVER } = catalog()
  const where = (d: (typeof SCOPES)[number]) => {
    const places = d.servers === 'chats' ? chats : d.servers === 'pick' ? servers : []
    return (d.scope === 'servers' || PER_SERVER.includes(d.scope) || d.servers === 'chats') &&
      places.length
      ? places.join(', ')
      : null
  }
  const held = SCOPES.filter(d => scopes.includes(d.scope))
  return GROUPS.map(group => ({
    group,
    warning: group === 'Strongest',
    lines: held.filter(d => d.group === group).map(d => ({ line: d.line, where: where(d) })),
  })).filter(g => g.lines.length > 0)
}

export const madeByLine = (
  application: { kind: ApplicationKind; madeBy: readonly string[] },
  instanceName: string
) =>
  application.kind === 'proxy'
    ? `Run by ${instanceName}`
    : application.madeBy.length
      ? `Made by ${application.madeBy.join(', ')}`
      : 'No owner'

export const devicesLine = (devices: number) =>
  devices > 0 ? `Signed in on ${devices} ${devices === 1 ? 'device' : 'devices'}` : null

export const grantLabels = {
  activity: 'What it did as you',
  change: 'Change what it can do',
  encrypted: 'Give or change encrypted access',
  sign_out: 'Sign out everywhere',
  remove: 'Remove',
}
export type GrantAction = keyof typeof grantLabels
const MENU = [
  { id: 'grant.activity', label: grantLabels.activity },
  { id: 'grant.change', label: grantLabels.change },
  { id: 'grant.encrypted', label: grantLabels.encrypted },
  { id: 'grant.sign_out', label: grantLabels.sign_out },
  { id: 'grant.remove', label: grantLabels.remove },
  { id: 'grant.report', label: 'Report' },
] as const

const PROXY_MENU: readonly string[] = ['grant.sign_out', 'grant.remove', 'grant.report']

export const menu = (holdsKeys: boolean, kind: ApplicationKind) =>
  MENU.filter(m =>
    kind === 'proxy' ? PROXY_MENU.includes(m.id) : m.id !== 'grant.encrypted' || holdsKeys
  )

export const removeConfirm = (name: string) => ({
  title: `Remove ${name}?`,
  text: "It is signed out everywhere, leaves your encrypted chats, and can't use your account. Data it already has is up to the application.",
  option: 'Also delete the webhooks it added',
})

export const ENCRYPTED_REVIEW_SECS = 24 * 3600
export const UNUSED_GRANT_DAYS = 90

export type EncryptedState =
  { state: 'none' | 'on' | 'review' | 'unused' } | { state: 'waiting'; channels: readonly string[] }

export const encryptedNote = (name: string, e: EncryptedState) => {
  switch (e.state) {
    case 'review':
      return { text: `${name} asks to read your encrypted chats`, action: 'Review' }
    case 'unused':
      return {
        text: `${name} no longer reads your encrypted chats. It was not used for ${UNUSED_GRANT_DAYS} days.`,
        action: 'Give access again',
      }
    case 'waiting': {
      const text = waitingLine(e.channels)
      return text ? { text, action: null } : null
    }
    case 'none':
    case 'on':
      return null
  }
}

export const ACTIVITY_PER_GRANT = 10_000
export const ACTIVITY_PER_APPLICATION = 1_000_000
export type ActivityKeep = 'detail' | 'fold_oldest' | 'counts_only'

export const activityKeep = (grantRows: number, applicationRows: number): ActivityKeep =>
  applicationRows >= ACTIVITY_PER_APPLICATION
    ? 'counts_only'
    : grantRows >= ACTIVITY_PER_GRANT
      ? 'fold_oldest'
      : 'detail'

export const activityNote = (keep: ActivityKeep) =>
  keep === 'counts_only' ? 'Only daily counts are kept for this application.' : null

export const readsLine = (places: readonly { place: string; count: number }[], dms: number) => {
  const parts = places
    .filter(p => p.count > 0)
    .map(p => `${p.count} ${p.count === 1 ? 'message' : 'messages'} in ${p.place}`)
  if (dms > 0) parts.push(`${dms} ${dms === 1 ? 'DM' : 'DMs'}`)
  return parts.length ? `Read ${parts.join(', ')}` : null
}

export type Access = Pick<ConnectedApplication, 'scopes' | 'servers' | 'joins'>
export const canUncheck = (scope: string) => scope !== 'openid' && scope !== 'profile'

// A grant may lose a permission even when the application required it on
// first sign-in. Only the choices which were actually approved can return.
export function changePermission(allowed: string[], picked: string[], scope: string, on: boolean) {
  if (!canUncheck(scope) || !allowed.includes(scope)) return picked
  if (scope === 'encrypted.send' && on && !picked.includes('encrypted.read')) return picked
  const next = toggle(picked, scope, on, { allowed, optional: allowed.filter(canUncheck) }).filter(
    key => allowed.includes(key)
  )
  return next.includes('encrypted.read') ? next : next.filter(key => key !== 'encrypted.send')
}

export function narrower(grant: Access, edit: Access): Access {
  const keep = (old: string[], next: string[]) => old.filter(x => next.includes(x))
  let scopes = grant.scopes.filter(s => !canUncheck(s) || edit.scopes.includes(s))
  if (!scopes.includes('encrypted.read')) scopes = scopes.filter(s => s !== 'encrypted.send')
  const joins = keep(grant.joins, edit.joins)
  // An empty list on a join permission means any server. Clearing a
  // previously limited selection instead removes the permission.
  if (grant.joins.length && !joins.length) scopes = scopes.filter(s => s !== 'servers.join')
  return {
    scopes,
    servers: scopes.includes('servers') ? keep(grant.servers, edit.servers) : [],
    joins: scopes.includes('servers.join') ? joins : [],
  }
}

export const older = (page: GrantActivity) => page.before !== null || page.next_offset !== null
export const activityPage = (page: GrantActivity) => ({
  // Both histories are paged independently. Skip the first page of
  // details entirely once exhausted. Offset pages can still have counts.
  before: page.before ?? 1,
  offset: page.next_offset ?? page.write_counts.length,
})

export function mergeActivity(prev: GrantActivity, page: GrantActivity): GrantActivity {
  const counts = new Map<string, GrantWriteCount>()
  for (const row of [...prev.write_counts, ...page.write_counts])
    counts.set(JSON.stringify([row.day, row.action, row.place]), row)
  return {
    ...page,
    writes: [...new Map([...prev.writes, ...page.writes].map(row => [row.id, row])).values()],
    write_counts: Array.from(counts.values()),
  }
}

type Day = { day: number; writes: GrantWrite[]; reads: GrantReadCount[]; counts: GrantWriteCount[] }
export function days(activity: GrantActivity) {
  const seen = new Map<number, Day>()
  const at = (day: number): Day => {
    let group = seen.get(day)
    if (!group) {
      group = { day, writes: [], reads: [], counts: [] }
      seen.set(day, group)
    }
    return group
  }
  for (const row of activity.writes) at(Math.floor(row.at / 86400)).writes.push(row)
  for (const row of activity.reads) at(row.day).reads.push(row)
  for (const row of activity.write_counts) at(row.day).counts.push(row)
  return [...seen.values()].sort((a, b) => b.day - a.day)
}

const messageActions: Record<string, string> = {
  send_channel_message: 'Sent a message',
  send_dm_message: 'Sent a direct message',
  send_thread_message: 'Replied in a thread',
  add_reaction: 'Reacted to a message',
  remove_reaction: 'Removed a reaction',
  edit_message: 'Edited a message',
  pin_message: 'Pinned a message',
  unpin_message: 'Unpinned a message',
}
const otherActions: Record<string, string> = {
  join_server: 'Joined a server',
  leave_server: 'Left a server',
  delete_message: 'Deleted a message',
  mark_read: 'Marked messages as read',
  create_report: 'Filed a report',
}
export const actionName = (key: string) =>
  messageActions[key] ?? otherActions[key] ?? key.replaceAll('_', ' ')
export function messageLink(row: GrantWrite): number | null {
  const id = Number(row.target)
  return Object.hasOwn(messageActions, row.action) && Number.isSafeInteger(id) && id > 0 ? id : null
}
