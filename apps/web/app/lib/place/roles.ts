import { registerAppActions } from '../actions'
import { ctxFor } from '../actions/ctx'
import { itemFor, openActionMenu } from '../actions/menu'
import { deleteHostedRole, deletePeerRole, movePeerRoles } from '../actions/role'
import type { Target } from '../actions/types'
import type { AccountSession } from '../client/session'
import { droppedOrder } from '../hierarchy'
import { p2pName, type P2pName } from '../names'
import { RULES_NEXT } from '../p2p/acl/rules'
import type { P2pApp } from '../p2p/app/runtime'
import { ROLE_LOCKED, fromHex, hex, placeRole, shownOrder, viewCan } from '../p2p/roles'
import type { RoleView, ServerView } from '../p2p/server'
import { ownsP2pServer } from '../p2p/server/types'
import { EVERYONE, P } from '../p2p/state'
import { NO_GRANT, bitsBlock, everyoneItems, permItems, type PermItem } from '../perm_source'
import { HOSTED, baseBits, fromWire } from '../perms'
import { hostedShown, roleIcon } from '../role_looks'
import { canSetRoleBits, movableRoles, roleDeleteBlock, roleEditBlock } from '../rules'
import { memberState, myRank, serverAdminPerms } from '../selectors'
import type { RChatState } from '../store_types'
import { Perm, hasPerm, type Role, type ServerDetail } from '../types'
import { hostedTimer, managedTimer, peerTimer, type SaveTimer } from './timer'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'

// One role as the roles section draws it.
export interface RoleEntry {
  key: string
  name: string
  color: string | null
  icon: string | null
  hoist: boolean
  tint: boolean
  bits: bigint
  // Why the reader can't change it; null when they can.
  locked: string | null
  // Why it can't be deleted; null when it can.
  deleteBlock: string | null
  // Whether it is drawn with a delete button at all, and with its fields (else as text).
  deletable: boolean
  fields: boolean
  // It moves by drag and by keys.
  movable: boolean
  // Whether anyone may mention it, where the place has that switch, and why it can't change.
  mentionable: boolean | null
  requiresTotp?: boolean
  disappearSeconds: number
  mentionBlock: string | null
  // How many members hold it, where the place counts them.
  holders: number | null
}

export interface RolesState {
  ready: boolean
  // Rank order, highest first: the rows above the movable ones, then the movable ones.
  fixed: RoleEntry[]
  movable: RoleEntry[]
  // The order the member list shows them in, and whether it follows rank.
  shown: RoleEntry[]
  follows: boolean
  // The switches of a role, and of @everyone where it shows.
  items: PermItem[]
  everyone: { bits: bigint; items: PermItem[]; locked: string | null } | null
  // Who holds every permission, where the place names its owners.
  owners: P2pName | null
  // The rank order waits for a confirmation.
  orderNotice: boolean
  // Whether the reader may make a role, and the longest name one takes.
  canCreate: boolean
  nameMax: number | undefined
  // The names are the reader's own text.
  own: boolean
  // What the rank tab says under the list.
  note: string | null
  // The tabs (rank and display) show.
  tabs: boolean
}

export type RoleStep = 'up' | 'down' | 'show_up' | 'show_down' | 'show_ranked'

export interface Roles {
  state: Live<RolesState>
  // Why switching a role's (or @everyone's, `key` null) permissions to `next` is refused.
  blockOf: (key: string | null, next: bigint) => string | null
  setBits: (key: string | null, next: bigint) => void
  rename: (key: string, name: string) => void
  recolor: (key: string, color: string) => void
  restyle: (key: string, patch: { icon?: string | null; hoist?: boolean; tint?: boolean }) => void
  setTimer: SaveTimer
  setMentionable: (key: string, on: boolean) => void
  setRequiresTotp?: (key: string, on: boolean) => void
  remove: (key: string) => void
  create: (name: string, color: string) => Promise<unknown>
  // Moves a movable role to `index` among the movable ones.
  move: (key: string, index: number) => void
  confirmOrder: () => void
  menu: (key: string, x: number, y: number) => void
  // What a step of the role's menu does; undefined where it can't move that way.
  step: (key: string, step: RoleStep) => (() => void) | undefined
}

const WAITING: RolesState = {
  ready: false,
  fixed: [],
  movable: [],
  shown: [],
  follows: true,
  items: [],
  everyone: null,
  owners: null,
  orderNotice: false,
  canCreate: false,
  nameMax: undefined,
  own: false,
  note: null,
  tabs: false,
}

const RANK_NOTE = 'Drag a role, or press Alt+Up and Alt+Down on it, to move it.'
const P2P_NOTE =
  'Members get the permissions of all their roles; their highest role decides who they can act on. You can only change roles below your highest one. ' +
  RANK_NOTE
const NEEDS_ROLES = 'Needs Manage roles'
const NO_MENTION = 'Needs the Mention everyone and roles permission'

const runOf = (account: AccountSession, id: string, target: Target, app?: P2pApp) => {
  registerAppActions()
  return itemFor(id, ctxFor(account.store.getState(), target, 'menu', account, app))?.action
}

const setRoleTimer = (read: () => RolesState, save: SaveTimer) =>
  managedTimer(key => {
    const { fixed, movable } = read()
    const role = fixed.find(r => r.key === key) ?? movable.find(r => r.key === key)
    return role ? role.locked : 'Choose an available role.'
  }, save)

// A server's roles from account settings or from a staff page's copy.
// `after` runs once a change is through.
export const hostedRoles = (
  account: AccountSession,
  server: string,
  read: (s: RChatState) => ServerDetail | undefined,
  after: () => void = () => {}
): Roles => {
  const { store } = account
  const done = account.lifetime.inSession(after)
  type Facts = {
    detail: ServerDetail
    limit: bigint | undefined
    confirmed: boolean
    rank: ReturnType<typeof myRank>
    exempt: boolean
  }
  const factsOf = (s: RChatState): Facts | null => {
    const detail = read(s)
    if (!detail) return null
    const limit = s.me?.is_site_admin ? undefined : serverAdminPerms(s, server)
    const me = s.me ? memberState(s, server, s.me.username) : null
    return {
      detail,
      limit,
      confirmed: detail.roles_order_confirmed === true,
      rank: myRank(s, server),
      exempt: limit === undefined || (me?.is_admin === true && me.perms === 0n),
    }
  }
  const role = (key: string) => read(store.getState())?.roles.find(r => String(r.id) === key)
  const target = (r: Role): Target | null => {
    const f = factsOf(store.getState())
    if (!f || f.detail.roles_version === undefined) return null
    const { roles } = f.detail
    return {
      kind: 'role',
      server,
      role: r,
      order: roles.map(x => x.id),
      display: hostedShown(roles).map(x => x.id),
      follows: roles.every(x => x.display_position === null || x.display_position === undefined),
      movable: movableRoles(roles, f.limit, f.detail.role_limits, f.rank, f.confirmed),
      version: f.detail.roles_version,
      after: done,
    }
  }
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        const detail = read(s)
        return [
          detail,
          s.me,
          detail ? s.members[server] : undefined,
          detail ? s.memberInfo[server] : undefined,
        ] as const
      },
      (): RolesState => {
        const f = factsOf(initial ? store.getInitialState() : store.getState())
        if (!f) return WAITING
        const { detail, limit, confirmed, rank } = f
        const versioned = detail.roles_version !== undefined
        const movableIds = versioned
          ? movableRoles(detail.roles, limit, detail.role_limits, rank, confirmed)
          : []
        const entry = (r: Role): RoleEntry => {
          const locked =
            limit === undefined
              ? null
              : roleEditBlock(limit, false, r, detail.role_limits, rank, confirmed)
          const deleteBlock =
            limit === undefined
              ? null
              : roleDeleteBlock(limit, false, r, detail.role_limits, rank, confirmed)
          return {
            key: String(r.id),
            name: r.name,
            color: r.color || null,
            icon: r.icon ?? null,
            hoist: r.hoist === true,
            tint: r.color_names !== false,
            bits: r.perms,
            locked,
            deleteBlock,
            deletable: true,
            fields: true,
            movable: movableIds.includes(r.id),
            disappearSeconds: r.disappear_seconds ?? 0,
            mentionable: !!r.mentionable,
            requiresTotp: r.requires_totp,
            mentionBlock:
              locked ??
              (!r.mentionable && limit !== undefined && !hasPerm(limit, Perm.MentionEveryone)
                ? NO_MENTION
                : null),
            holders: null,
          }
        }
        const all = detail.roles.map(entry)
        const firstMovable = all.findIndex(e => e.movable)
        const split = firstMovable === -1 ? all.length : firstMovable
        return {
          ready: true,
          fixed: all.slice(0, split),
          movable: all.slice(split),
          shown: hostedShown(detail.roles).flatMap(
            x => all.find(e => e.key === String(x.id)) ?? []
          ),
          follows: detail.roles.every(
            x => x.display_position === null || x.display_position === undefined
          ),
          items: permItems(HOSTED),
          everyone: versioned
            ? {
                bits: detail.everyone_perms ?? baseBits(),
                items: everyoneItems(HOSTED),
                locked: null,
              }
            : null,
          owners: null,
          orderNotice: versioned && !confirmed,
          canCreate: true,
          nameMax: undefined,
          own: true,
          note: versioned ? RANK_NOTE : null,
          tabs: versioned,
        }
      }
    )
  const update = (key: string, patch: Parameters<RChatState['updateRole']>[2]) =>
    void store.getState().updateRole(server, Number(key), patch).then(done)
  const get = state(false)
  return {
    state: {
      get,
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    blockOf: (key, next) => {
      const f = factsOf(store.getState())
      if (!f) return null
      if (key === null) {
        const value = f.detail.everyone_perms ?? baseBits()
        return bitsBlock(f.detail.my_perms ?? f.limit ?? 0n, f.exempt, value, next)
      }
      const r = role(key)
      if (!r || f.limit === undefined) return null
      return canSetRoleBits(f.limit, r.perms, next, f.confirmed) ? null : NO_GRANT
    },
    setBits: (key, next) => {
      if (key !== null) return update(key, { perms: next })
      const value = read(store.getState())?.everyone_perms ?? baseBits()
      void store
        .getState()
        .setEveryonePerms(server, next, value ^ next)
        .then(done)
    },
    rename: (key, name) => update(key, { name }),
    recolor: (key, color) => update(key, { color }),
    restyle: (key, { icon, hoist, tint }) =>
      update(key, {
        ...(icon !== undefined ? { icon } : {}),
        ...(hoist !== undefined ? { hoist } : {}),
        ...(tint !== undefined ? { color_names: tint } : {}),
      }),
    setTimer: setRoleTimer(get, hostedTimer(account, server, 'role', done)),
    setMentionable: (key, on) => update(key, { mentionable: on }),
    setRequiresTotp: (key, on) => update(key, { requires_totp: on }),
    remove: key => {
      const r = role(key)
      if (r) deleteHostedRole(account, server, r, done)
    },
    create: (name, color) =>
      store.getState().createRole(server, { name, color, perms: 0n }).then(done),
    move: (key, index) => {
      const r = role(key)
      const t = r ? target(r) : null
      if (!t || t.kind !== 'role') return
      const next = droppedOrder(t.order, t.movable, r!.id, index)
      if (next) void store.getState().setRoleOrder(server, next, t.version).then(done)
    },
    confirmOrder: () => {
      const v = read(store.getState())?.roles_version
      if (v !== undefined) void store.getState().confirmRoleOrder(server, v).then(done)
    },
    menu: (key, x, y) => {
      const r = role(key)
      const t = r ? target(r) : null
      if (!t) return
      registerAppActions()
      openActionMenu(x, y, t, undefined, account)
    },
    step: (key, step) => {
      const r = role(key)
      const t = r ? target(r) : null
      return t ? runOf(account, `role_${step}`, t) : undefined
    },
  }
}

const peer = (app: P2pApp, room: string): Roles => {
  const { useP2p, p2p, p2pServer } = app
  const account = app.owner
  const view = () => useP2p.getState().servers[room]
  const roleOf = (key: string) => view()?.roles.find(r => r.id === key)
  const lockOf = (v: ServerView, r: RoleView) =>
    !viewCan(v, P.ManageRoles) ? NEEDS_ROLES : r.below ? null : ROLE_LOCKED
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        return [s.servers[room], s.me] as const
      },
      ([v, me]): RolesState => {
        if (!v) return WAITING
        const edit = viewCan(v, P.ManageRoles)
        const entry = (r: RoleView): RoleEntry => {
          const locked = lockOf(v, r)
          return {
            key: r.id,
            name: r.name,
            color: hex(r.color) ?? null,
            icon: roleIcon(r.icon),
            hoist: r.hoist,
            tint: r.tint,
            bits: BigInt(r.bits),
            locked,
            deleteBlock: null,
            deletable: edit && r.below && (!r.held || viewCan(v, P.ManageChannels)),
            fields: locked === null,
            movable: edit && r.below,
            disappearSeconds: r.disappear_seconds ?? 0,
            mentionable: r.mentionable === true,
            mentionBlock:
              locked ?? (!r.mentionable && !viewCan(v, P.MentionEveryone) ? NO_MENTION : null),
            holders: r.holders,
          }
        }
        const all = v.roles.map(entry)
        const owners = v.owners.length ? v.owners : v.owner ? [v.owner] : []
        return {
          ready: true,
          fixed: all.filter(e => !e.movable),
          movable: all.filter(e => e.movable),
          shown: shownOrder(v.roles).flatMap(id => all.find(e => e.key === id) ?? []),
          follows: v.roles.every(r => r.dpos === null),
          items: permItems(v.rules),
          everyone: {
            bits: BigInt(v.everyone),
            items: everyoneItems(v.rules),
            locked: !edit ? NEEDS_ROLES : v.rank[0] > -1 ? null : ROLE_LOCKED,
          },
          owners: owners.length
            ? p2pName(owners.map(ik => app.memberName(room, ik)).join(', '))
            : null,
          orderNotice: false,
          canCreate: edit,
          nameMax: p2p.limits().server.roleNameMax,
          own: ownsP2pServer(v, me),
          note: edit ? P2P_NOTE : null,
          tabs: true,
        }
      }
    )
  const valueOf = (v: ServerView, key: string | null) =>
    key === null ? v.everyone : (v.roles.find(r => r.id === key)?.bits ?? 0)
  const target = (r: RoleView): Target | null => {
    const v = view()
    return v ? { kind: 'p2p_role', v, r } : null
  }
  const get = state(false)
  return {
    state: {
      get,
      initial: state(true),
      subscribe: changed => useP2p.subscribe(changed),
    },
    blockOf: (key, to) => {
      const v = view()
      if (!v) return null
      const value = valueOf(v, key)
      const next = Number(to)
      const own = ownsP2pServer(v, useP2p.getState().me)
      return v.rules >= RULES_NEXT
        ? bitsBlock(
            fromWire(v.perms, v.rules),
            own,
            fromWire(value, v.rules),
            fromWire(next, v.rules)
          )
        : (next & ~value & ~v.perms) === 0
          ? null
          : NO_GRANT
    },
    setBits: (key, to) => {
      const v = view()
      if (!v) return
      const value = valueOf(v, key)
      const next = Number(to)
      const bit = next ^ value
      void p2pServer.setRoleBit(room, key ?? EVERYONE, bit, (next & bit) !== 0)
    },
    rename: (key, name) => {
      const r = roleOf(key)
      if (r) void p2pServer.editRole(room, key, { name, color: r.color })
    },
    recolor: (key, color) => {
      const r = roleOf(key)
      if (r) void p2pServer.editRole(room, key, { name: r.name, color: fromHex(color) })
    },
    restyle: (key, patch) => void p2pServer.editRole(room, key, patch),
    setTimer: setRoleTimer(get, peerTimer(app, room, 'role')),
    setMentionable: (key, on) => void p2pServer.editRole(room, key, { ment: on }),
    remove: key => {
      const v = view()
      const r = roleOf(key)
      if (v && r) deletePeerRole(app, v, r, account)
    },
    create: (name, color) => p2pServer.createRole(room, { name, color: fromHex(color), bits: 0 }),
    move: (key, index) => {
      const v = view()
      if (!v) return
      const fixed = v.roles.filter(r => !(viewCan(v, P.ManageRoles) && r.below)).length
      movePeerRoles(
        app,
        v,
        placeRole(v.roles, key, fixed + index, v.rank, p2p.limits().server),
        account
      )
    },
    confirmOrder: () => {},
    menu: (key, x, y) => {
      const r = roleOf(key)
      const t = r ? target(r) : null
      if (t) openActionMenu(x, y, t, undefined, account, app)
    },
    step: (key, step) => {
      const r = roleOf(key)
      const t = r ? target(r) : null
      return t ? runOf(account, `role_${step}`, t, app) : undefined
    },
  }
}

// The roles of a server or a room for its settings: rank and display order, names, colors,
// looks and permissions, and @everyone.
export const roles = defineFeature<Roles>('roles', {
  hostedServer: place => hostedRoles(place.account, place.server, s => s.servers[place.server]),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
