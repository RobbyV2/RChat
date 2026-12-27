import type { RemoteMembership } from '../api/gen'
import type { HomeActor } from '../client/home_actors'
import { cell } from '../place/live'
import { joinDisabled, supportsRemote, placeKey } from '../remote/servers'

export type Membership = Pick<
  RemoteMembership,
  'host' | 'server' | 'joined_at' | 'unread' | 'mentions'
>

export interface RemoteFeed {
  actor: HomeActor
  session: AbortSignal
  active(): boolean
  publish(rows: readonly RemoteMembership[]): () => void
  rows: ReturnType<typeof cell<ReadonlyMap<string, Membership>>>
}

export function remoteFeed(actor: HomeActor, current: () => boolean): RemoteFeed {
  const { account } = actor
  const session = account.lifetime.sessionMark()
  const token = account.store.getState().token
  const rows = cell<ReadonlyMap<string, Membership>>(new Map())
  const active = () => {
    const state = account.store.getState()
    return (
      !actor.peer &&
      !session.aborted &&
      token === state.token &&
      current() &&
      supportsRemote(state) &&
      !joinDisabled(state)
    )
  }
  return {
    actor,
    session,
    active,
    rows,
    publish(items) {
      if (!active()) return () => {}
      const list = new Map<string, Membership>()
      for (const row of items) {
        if (row.state !== 'active') continue
        const { host, server, joined_at, unread, mentions } = row
        list.set('remote/' + placeKey(row), { host, server, joined_at, unread, mentions })
      }
      rows.set(list)
      return () => {
        if (rows.get() === list) rows.set(new Map())
      }
    },
  }
}
