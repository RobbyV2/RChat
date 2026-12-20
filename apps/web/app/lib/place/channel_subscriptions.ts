import { operation, sendTo } from '../asks'
import { ops, type FollowStateView } from '../api/gen'
import type { DeliveryState } from '../channel_follows'
import { isOff } from '../features/switches'
import { roomSwitches } from '../features/parts'
import { fromPages, type Page, type PagesSource } from '../load'
import { serverAdminPerms } from '../selectors'
import { Perm, hasPerm } from '../types'
import { hostedSwitches } from './features'
import type { HostedServer, P2pRoom } from './place'
import { followManagerBits, P } from '../p2p/acl/rules'
import { viewCan } from '../p2p/roles'

export interface FollowDestination {
  server: string
  name: string
  channels: { id: string; name: string; takes: boolean }[]
}
export interface SubscriptionRow {
  id: string
  server: string
  channel: string
  owner: string | null
  state: DeliveryState
  at: number
  error: string | null
}
export interface FollowerRow {
  id: string
  name: string
  state: DeliveryState
  at: number
}
export interface Subscriptions {
  canFollow(ch: string): boolean
  canManage(ch: string): boolean
  canSeeFollowers(ch: string): boolean
  count(ch: string): number | null
  localChannels(): FollowDestination['channels']
  targets(offset?: number): Promise<{ items: FollowDestination[]; next: number | null }>
  follow(ch: string, into: string, target: string): Promise<void>
  subscriptions(ch: string): PagesSource<SubscriptionRow>
  followers(ch: string): PagesSource<FollowerRow>
  remove(id: string): Promise<void>
  removeFollower(ch: string, id: string): Promise<void>
  move(id: string, ch: string): Promise<void>
  takeOver(id: string): Promise<void>
}
const num = (value: string) => {
  const id = Number(value)
  if (!Number.isSafeInteger(id) || id <= 0) throw new Error('Channel not found')
  return id
}
const q = (after: string | null) => (after ? { after: Number(after) } : {})
const end = (n: number | null) => (n === null ? null : String(n))
const stateOf = (s: FollowStateView, owner: boolean): DeliveryState => {
  const c = s.reason?.control
  if (s.state === 'ended')
    return { ended: c === 'not_announcement' || c === 'removed_by_source' ? c : 'source_deleted' }
  if (s.state === 'paused') {
    if (c === 'following') return { paused: 'site_off' }
    if (c === 'follow_out') return { paused: 'source_off' }
    if (c === 'follow_in')
      return { paused: s.reason?.kind === 'off_channel' ? 'channel_off' : 'destination_off' }
    return { paused: owner ? 'owner_cant_see' : 'no_owner' }
  }
  return 'live'
}
export function hostedSubscriptions(place: HostedServer): Subscriptions {
  const { account, server } = place,
    store = account.store
  const current = () => store.getState()
  const detail = () => current().servers[server]
  const row = (ch: string) => detail()?.channels.find(c => String(c.id) === ch)
  const manager = (ch: string, b: bigint) => !!row(ch) && hasPerm(detail()?.my_perms ?? 0n, b)
  return {
    localChannels: () =>
      detail()
        ?.channels.filter(c => c.kind === 'text')
        .map(c => ({
          id: String(c.id),
          name: c.name,
          takes: !isOff(hostedSwitches(current(), server, c.id).on('follow_in')),
        })) ?? [],
    canFollow: ch =>
      !!current().me &&
      !!row(ch)?.announcement &&
      hostedSwitches(current(), server, num(ch)).part('follow_out') !== null,
    canManage: ch =>
      row(ch)?.follows != null &&
      (manager(ch, Perm.ManageWebhooks) || manager(ch, Perm.ManageChannels)),
    canSeeFollowers: ch => manager(ch, Perm.ManageChannels),
    count: ch => row(ch)?.followers ?? null,
    targets: async (offset = 0) => {
      const mark = account.lifetime.sessionMark()
      const names = () =>
        current()
          .me?.servers.filter(s => s.name !== server)
          .map(s => s.name) ?? []
      while (names().length < offset + 50 && current().serversMore) {
        const previous = names().length
        await current().loadMoreServers()
        if (mark.aborted || names().length === previous) break
      }
      const all = names()
      const page = all.slice(offset, offset + 50)
      const items: FollowDestination[] = []
      for (let i = 0; i < page.length; i += 6) {
        if (mark.aborted) return { items: [], next: null }
        const batch = page.slice(i, i + 6)
        const fetched = await Promise.allSettled(batch.map(id => current().discoverChannels(id)))
        if (mark.aborted) return { items: [], next: null }
        const st = current()
        for (const [index, id] of batch.entries()) {
          const detail = st.servers[id]
          if (fetched[index].status !== 'fulfilled' || !detail) continue
          const rights = st.me?.is_site_admin ? serverAdminPerms(st, id) : detail.my_perms
          if (!hasPerm(rights, Perm.ManageWebhooks) && !hasPerm(rights, Perm.ManageChannels))
            continue
          items.push({
            server: id,
            name: detail.display_name,
            channels: detail.channels
              .filter(c => c.kind === 'text')
              .map(c => ({
                id: String(c.id),
                name: c.name,
                takes: !isOff(hostedSwitches(st, id, c.id).on('follow_in')),
              })),
          })
        }
      }
      const end = offset + page.length
      return {
        items,
        next: page.length && (all.length > end || current().serversMore) ? end : null,
      }
    },
    follow: async (ch, _into, target) => {
      await sendTo(
        account,
        operation(ops.create_follow, { path: { id: num(ch) }, body: { channel_id: num(target) } })
      )
    },
    subscriptions: ch =>
      fromPages(
        account.time,
        async after => {
          const page = await sendTo(
            account,
            operation(ops.list_follows, { path: { id: num(ch) }, query: q(after) })
          )
          return {
            items: page.items.map(f => ({
              id: String(f.id),
              server: f.source.server,
              channel: f.source.channel,
              owner: f.owner?.display_name ?? null,
              state: stateOf(f.state, !!f.owner),
              at: f.created_at * 1000,
              error: f.last_error,
            })),
            next: end(page.next),
          }
        },
        f => f.id
      ),
    followers: ch =>
      fromPages(
        account.time,
        async after => {
          const page = await sendTo(
            account,
            operation(ops.list_followers, { path: { id: num(ch) }, query: q(after) })
          )
          return {
            items: page.items.map(f => ({
              id: String(f.id),
              name: f.icon.display_name,
              state: stateOf(f.state, true),
              at: f.created_at * 1000,
            })),
            next: end(page.next),
          }
        },
        f => f.id
      ),
    remove: async id => {
      await sendTo(account, operation(ops.delete_follow, { path: { id: num(id) } }))
    },
    removeFollower: async (ch, id) => {
      await sendTo(
        account,
        operation(ops.remove_follower, { path: { id: num(ch), follow_id: num(id) } })
      )
    },
    move: async (id, ch) => {
      await sendTo(
        account,
        operation(ops.update_follow, { path: { id: num(id) }, body: { channel_id: num(ch) } })
      )
    },
    takeOver: async id => {
      await sendTo(
        account,
        operation(ops.update_follow, { path: { id: num(id) }, body: { take_over: true } })
      )
    },
  }
}
function page<T>(rows: T[], after: string | null): Page<T> {
  const i = Number(after ?? 0)
  return { items: rows.slice(i, i + 50), next: i + 50 < rows.length ? String(i + 50) : null }
}
export function peerSubscriptions(place: P2pRoom): Subscriptions {
  const { app, room } = place,
    sv = app.p2pServer,
    current = () => app.useP2p.getState(),
    view = () => current().servers[room]
  const manages = () =>
    !!view() &&
    (view()!.owners.includes(current().me ?? '') || (view()!.perms & followManagerBits()) !== 0)
  const known = (ch: string) => view()?.channels.find(c => c.id === ch)
  const lists = (ch: string) => sv.followingLists(room, ch)
  // P2P Manage channels belongs to the room. Channel masks only carry channel permissions.
  const canSeeFollowers = (ch: string) => {
    const v = view()
    return !!v && viewCan(v, P.ManageChannels) && !!known(ch)
  }
  return {
    localChannels: () =>
      view()
        ?.channels.filter(c => c.kind === 'text')
        .map(c => ({
          id: c.id,
          name: c.name,
          takes:
            roomSwitches(view()?.features, null, c.features ?? {}, false).part('follow_in') !==
            null,
        })) ?? [],
    canFollow: ch =>
      !!known(ch)?.announcement &&
      roomSwitches(view()?.features, null, known(ch)?.features ?? {}, false).part('follow_out') !==
        null,
    canManage: ch => !!known(ch) && manages(),
    canSeeFollowers,
    count: ch => (canSeeFollowers(ch) ? lists(ch).followers.length : null),
    targets: async (offset = 0) => {
      const eligible = Object.entries(current().servers).filter(
        ([id, s]) =>
          id !== room &&
          (s.owners.includes(current().me ?? '') || (s.perms & followManagerBits()) !== 0)
      )
      const items = eligible.slice(offset, offset + 50).map(([id, s]) => ({
        server: id,
        name: s.name,
        channels: s.channels
          .filter(c => c.kind === 'text' && !c.gone)
          .map(c => ({
            id: c.id,
            name: c.name,
            takes:
              roomSwitches(s.features, null, c.features ?? {}, false).part('follow_in') !== null,
          })),
      }))
      return { items, next: offset + 50 < eligible.length ? offset + 50 : null }
    },
    follow: async (ch, into, target) => {
      await sv.followChannel(room, ch, into, target)
    },
    subscriptions: ch =>
      fromPages(
        app.owner.time,
        async after =>
          page(
            lists(ch).follows.map(f => ({
              id: f.id,
              server: f.rn,
              channel: f.cn,
              owner: view()?.members.find(m => m.ik === f.keeper)?.name ?? null,
              state: f.state,
              at: f.at,
              error: f.error ?? null,
            })),
            after
          ),
        f => f.id
      ),
    followers: ch =>
      fromPages(
        app.owner.time,
        async after =>
          page(
            lists(ch).followers.map(f => ({
              id: f.id,
              name: f.dn,
              state: 'live' as const,
              at: f.at,
            })),
            after
          ),
        f => f.id
      ),
    remove: async id => {
      await sv.changeFollow(room, id, { remove: true })
    },
    removeFollower: async (ch, id) => {
      await sv.removeFollower(room, ch, id)
    },
    move: async (id, ch) => {
      await sv.changeFollow(room, id, { channel: ch })
    },
    takeOver: async id => {
      await sv.changeFollow(room, id, { takeOver: true })
    },
  }
}
