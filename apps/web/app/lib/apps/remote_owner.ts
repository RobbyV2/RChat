import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { arr, bool, int, obj, str, type Infer } from '../schema'
import type { InstalledApp } from './installed'
import { remoteMember, remoteScope, remoteViewer } from './remote_scope'

const member = obj({
  member: str({ min: 1, max: 255 }),
  roles: arr(str({ min: 1, max: 80 }), { max: 128 }),
})
const access = obj({
  enabled: bool,
  revision: int({ min: 0 }),
  app_revision: int({ min: 1 }),
  members: arr(member, { max: 128 }),
  pending: int({ min: 0 }),
})
export type RemoteAccess = Infer<typeof access>
export type AccessChange =
  | { op: 'enable' | 'disable' }
  | { op: 'grant'; member: string; roles: string[] }
  | { op: 'revoke'; member: string }

const unique = (values: string[]) => new Set(values).size === values.length

// The shared enable switch and this one app's grants have different scopes.
// Never resubmit a list from another revision or silently reapply a conflict.
export function accessChange(
  app: InstalledApp,
  local: string,
  before: RemoteAccess,
  change: AccessChange
) {
  if (app.revision !== before.app_revision || app.dm != null || app.state !== 'on')
    throw new Error('Reopen the current server app to manage access.')
  const body = {
    enabled: before.enabled,
    revision: before.revision,
    app_revision: before.app_revision,
    members: before.members,
  }
  switch (change.op) {
    case 'enable':
      if (before.enabled || before.members.length) throw new Error('Refresh remote access first.')
      return { ...body, enabled: true }
    case 'disable':
      return { ...body, enabled: false, members: [] }
    case 'grant': {
      if (!before.enabled) throw new Error('Enable remote access before granting it.')
      const who = remoteMember(change.member, local)
      const declared = new Set(app.definition.roles?.map(r => r.name))
      if (!unique(change.roles) || change.roles.some(r => !declared.has(r)))
        throw new Error('Choose only roles declared by this app.')
      const others = before.members.filter(item => item.member !== who)
      if (others.length >= 128) throw new Error('This app already has 128 remote members.')
      return { ...body, members: [...others, { member: who, roles: [...change.roles] }] }
    }
    case 'revoke': {
      const members = before.members.filter(item => item.member !== change.member)
      if (members.length === before.members.length)
        throw new Error('Refresh the list of members first.')
      return { ...body, members }
    }
  }
}

export function remoteAccess(account: AccountSession, app: InstalledApp) {
  const scope = remoteScope(account, app)
  const path = { app: app.id }
  let current: RemoteAccess | undefined
  const checked = (answer: unknown, signal: AbortSignal) => {
    scope.guard(signal)
    const decoded = access.parse(answer)
    if (
      !decoded.ok ||
      decoded.value.app_revision !== app.revision ||
      !unique(decoded.value.members.map(m => m.member)) ||
      decoded.value.members.some(m => !unique(m.roles))
    )
      throw new Error('Reopen the app to check the latest grants.')
    current = decoded.value
    return current
  }
  return {
    scope,
    async read(stop: AbortSignal) {
      const signal = AbortSignal.any([scope.session, stop])
      scope.guard(signal)
      current = undefined
      return checked(
        await sendTo(account, ask.call(ops.app_remote_access, { path, signal })),
        signal
      )
    },
    async change(before: RemoteAccess, change: AccessChange, stop: AbortSignal) {
      const signal = AbortSignal.any([scope.session, stop])
      scope.guard(signal)
      if (before !== current) throw new Error('Refresh access before changing grants.')
      const body = accessChange(app, scope.local, before, change)
      if (body.enabled && !remoteViewer(account.store.getState()))
        throw new Error('Remote apps are off on this site.')
      current = undefined
      return checked(
        await sendTo(account, ask.call(ops.app_remote_manage, { path, body, signal })),
        signal
      )
    },
  }
}
