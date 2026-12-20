import type { AccountSession } from '../client/session'
import { hasAuthenticator } from '../identity/protections'
import { stepRole } from '../hierarchy'
import { ROLE_DOWN_TEXT } from '../p2p/flows'
import type { P2pApp } from '../p2p/app/runtime'
import {
  displayMoves,
  movesWarn,
  placeRole,
  shownOrder,
  viewCan,
  type DisplayMove,
  type Move,
} from '../p2p/roles'
import { ownsP2pServer, type MemberView, type RoleView, type ServerView } from '../p2p/server/types'
import { P } from '../p2p/state'
import { maskOf } from '../store'
import type { Role } from '../types'
import type { Action, ActionCtx, Target } from './types'

// What a role's row may do now: each step runs it, null where the role can't move that way.
interface RoleRow {
  move(step: -1 | 1): (() => void) | null
  show(step: -1 | 1): (() => void) | null
  ranked: (() => void) | null
  remove: (() => void) | null
}

// Deleting a role asks first, on both sides.
const confirmRoleDelete = (acct: AccountSession, name: string, held: boolean, run: () => void) =>
  acct.store.getState().askConfirm({
    title: 'Delete Role',
    body: `Delete ${name}?${held ? ' Members who have it lose it.' : ''}`,
    confirm: 'Delete',
    action: run,
  })

export const deleteHostedRole = (
  acct: AccountSession,
  server: string,
  role: Role,
  after: () => void
) =>
  confirmRoleDelete(
    acct,
    maskOf(acct.store.getState())(role.name),
    true,
    () => void acct.store.getState().deleteRole(server, role.id).then(after)
  )

type HostedRole = Extract<Target, { kind: 'role' }>

// A hosted role row: steps among the roles you may move, in the role order or the order roles
// show in.
const hostedRow = (ctx: ActionCtx, t: HostedRole): RoleRow => {
  const { acct } = ctx
  const after = acct.lifetime.inSession(() => t.after?.())
  const id = t.role.id
  const movable = t.movable.includes(id)
  const order = (step: -1 | 1) => stepRole(t.order, t.movable, id, step)
  const shown = (step: -1 | 1) => stepRole(t.display, t.movable, id, step)
  const display = (next: number[] | null) => () =>
    void acct.store.getState().setRoleDisplay(t.server, next, t.version).then(after)
  // Showing roles in role order again moves every role whose place changes: all must be movable.
  const follows = !t.follows && t.order.every((x, i) => t.display[i] === x || t.movable.includes(x))
  const denies = ctx.s.servers[t.server]?.role_limits?.channel_denies ?? []
  return {
    move: step => {
      const next = order(step)
      return next
        ? () => void acct.store.getState().setRoleOrder(t.server, next, t.version).then(after)
        : null
    },
    show: step => {
      const next = shown(step)
      return next ? display(next) : null
    },
    ranked: follows ? display(null) : null,
    remove:
      movable && !denies.includes(id)
        ? () => deleteHostedRole(acct, t.server, t.role, after)
        : null,
  }
}

// Role names in our own P2P server are our own text, never masked.
const peerMask = (app: P2pApp, v: ServerView, acct: AccountSession) =>
  maskOf(acct.store.getState(), ownsP2pServer(v, app.useP2p.getState().me))

// Moves that take rights away ask first.
export const movePeerRoles = (app: P2pApp, v: ServerView, moves: Move[], acct = app.owner) => {
  if (!moves.length) return
  const go = () => void app.p2pServer.moveRoles(v.id, moves)
  if (movesWarn(v.roles, moves))
    acct.store
      .getState()
      .askConfirm({ title: 'Move Role Down', body: ROLE_DOWN_TEXT, confirm: 'Move', action: go })
  else go()
}

// Taking a role from a P2P member; one's own asks first (nobody can give themselves a role back).
export const takePeerRole = (
  app: P2pApp,
  v: ServerView,
  m: MemberView,
  r: RoleView,
  acct = app.owner
) => {
  const take = () => void app.p2pServer.revokeRole(v.id, m.ik, r.id)
  if (m.ik !== app.useP2p.getState().me) return take()
  acct.store.getState().askConfirm({
    title: 'Remove Role',
    body: `Remove ${peerMask(app, v, acct)(r.name)} from yourself? You can't give it back to yourself.`,
    confirm: 'Remove',
    action: app.inIdentity(take),
  })
}

export const deletePeerRole = (app: P2pApp, v: ServerView, r: RoleView, acct = app.owner) =>
  confirmRoleDelete(
    acct,
    peerMask(app, v, acct)(r.name),
    r.holders > 0,
    app.inIdentity(() => void app.p2pServer.deleteRole(v.id, r.id))
  )

// A P2P role row: who manages roles moves the roles below them. Its channel rows hold its holders
// back: deleting it needs Manage channels.
const peerRow = (app: P2pApp, v: ServerView, r: RoleView, acct: AccountSession): RoleRow => {
  const edit = viewCan(v, P.ManageRoles)
  const at = v.roles.findIndex(x => x.id === r.id)
  const fixed = v.roles.filter(x => !x.below).length
  const own = edit && r.below
  const shows = (moves: DisplayMove[] | null) =>
    moves?.length ? () => void app.p2pServer.showRoles(v.id, moves) : null
  const to = (index: number) => () =>
    movePeerRoles(app, v, placeRole(v.roles, r.id, index, v.rank, app.p2p.limits().server), acct)
  const shown = (step: -1 | 1) => {
    const order = stepRole(
      shownOrder(v.roles),
      v.roles.filter(x => x.below).map(x => x.id),
      r.id,
      step
    )
    return order && displayMoves(v.roles, order, x => x.below, app.p2p.limits().server.roleStep)
  }
  // Showing roles in role order again: we clear the display positions of the roles we may change,
  // and only when that shows every role in role order.
  const ranked = () => {
    const ours = v.roles.filter(x => x.dpos !== null && x.below)
    const after = v.roles.map(x => (x.below ? { ...x, dpos: null } : x))
    if (!ours.length || shownOrder(after).some((id, i) => id !== v.roles[i].id)) return null
    return ours.map(x => ({ role: x.id, dpos: null }))
  }
  return {
    move: step => (own && (step < 0 ? at > fixed : at < v.roles.length - 1) ? to(at + step) : null),
    show: step => (own ? shows(shown(step)) : null),
    ranked: edit ? shows(ranked()) : null,
    remove:
      own && (!r.held || viewCan(v, P.ManageChannels))
        ? () => deletePeerRole(app, v, r, acct)
        : null,
  }
}

const rowOf = (ctx: ActionCtx): RoleRow | null => {
  const t = ctx.target
  if (t.kind === 'role') return hostedRow(ctx, t)
  if (t.kind === 'p2p_role' && ctx.identity) return peerRow(ctx.identity, t.v, t.r, ctx.acct)
  return null
}

const step = (pick: (row: RoleRow) => (() => void) | null): Pick<Action, 'available' | 'run'> => ({
  available: ctx => {
    const row = rowOf(ctx)
    return !!row && pick(row) !== null
  },
  run: ctx => {
    const row = rowOf(ctx)
    if (row) pick(row)?.()
  },
})

const onRole = { scope: 'server', targets: ['role', 'p2p_role'] } as const

// The menu of a role's row, hosted and P2P.
export const roleActions: Action[] = [
  { id: 'role_up', title: 'Move Up', ...onRole, order: 100, ...step(r => r.move(-1)) },
  { id: 'role_down', title: 'Move Down', ...onRole, order: 110, ...step(r => r.move(1)) },
  {
    id: 'role_show_up',
    title: 'Show Higher',
    subtitle: () => 'In the member list',
    ...onRole,
    order: 120,
    ...step(r => r.show(-1)),
  },
  {
    id: 'role_show_down',
    title: 'Show Lower',
    subtitle: () => 'In the member list',
    ...onRole,
    order: 130,
    ...step(r => r.show(1)),
  },
  {
    id: 'role_show_ranked',
    title: 'Show in Role Order',
    ...onRole,
    order: 140,
    ...step(r => r.ranked),
  },
  {
    id: 'role.requires_totp',
    title: 'Needs two-factor',
    scope: 'server',
    targets: ['role'],
    order: 150,
    available: ({ target }) =>
      target.kind === 'role' &&
      target.role.requires_totp !== undefined &&
      target.movable.includes(target.role.id),
    checked: ({ target }) => target.kind === 'role' && target.role.requires_totp === true,
    disabled: ({ target, s }) =>
      target.kind === 'role' && !target.role.requires_totp && !hasAuthenticator(s.me),
    subtitle: ({ target, s }) =>
      target.kind === 'role' && !target.role.requires_totp && !hasAuthenticator(s.me)
        ? 'Turn on two-factor for your own account first.'
        : undefined,
    run: ({ target, acct }) => {
      if (target.kind !== 'role') return
      const after = acct.lifetime.inSession(() => target.after?.())
      return acct.store
        .getState()
        .updateRole(target.server, target.role.id, { requires_totp: !target.role.requires_totp })
        .then(after)
    },
  },
  {
    id: 'role_delete',
    title: 'Delete Role',
    danger: true,
    ...onRole,
    order: 200,
    ...step(r => r.remove),
  },
]
