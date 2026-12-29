import { beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { RolesSection } from '../../components/roles_section'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import type { ServerView } from '../p2p/server'
import { P } from '../p2p/state'
import { featureAt, isUnsupported } from '../place/feature'
import { roles } from '../place/roles'
import { unload } from '../perms'
import type { RChatState } from '../store_types'
import { role, serverDetail, user } from './fixtures'
import { placeContract, type ContractWorld } from './helpers/place_contract'
import { loadPerms } from './helpers/perms'

beforeAll(() => loadPerms())

// Ann's side of a server or room she runs, with roles Crew (above) and Fans, and what the side
// is asked recorded.
const seat = (world: ContractWorld, calls: unknown[][]) => {
  const { place, account } = world.ann
  if (place.kind === 'hostedServer') {
    account.store.setState({
      servers: {
        [world.server]: serverDetail(world.server, {
          roles: [
            { ...role(1, '#ff0000', 0n), name: 'Crew', position: 2, requires_totp: false },
            { ...role(2, '#00ff00', 0n), name: 'Fans', position: 1 },
          ],
          roles_version: 3,
          roles_order_confirmed: true,
          everyone_perms: 0n,
        }),
      },
      me: {
        ...user('ann'),
        is_site_admin: true,
        servers: [{ name: world.server, is_admin: true }],
      },
      setMessageTimer: async (...a: unknown[]) => {
        calls.push(['timer', ...a])
        return null
      },
      updateRole: async (...a: unknown[]) => void calls.push(['update', ...a]),
      deleteRole: async (...a: unknown[]) => void calls.push(['delete', ...a]),
      createRole: async (...a: unknown[]) => void calls.push(['create', ...a]),
    } as unknown as Partial<RChatState>)
  } else if (place.kind === 'p2pRoom') {
    const r = (id: string, name: string, pos: number) => ({
      id,
      name,
      color: 0xff0000,
      pos,
      icon: null,
      hoist: false,
      tint: true,
      dpos: null,
      bits: 0,
      holders: 1,
      below: true,
      held: false,
    })
    const view = {
      id: world.room,
      name: 'Harbor',
      me: 'join',
      perms: P.ManageRoles | P.ManageChannels,
      rules: 5,
      rank: [Infinity, ''],
      everyone: 0,
      owners: ['A'],
      owner: 'A',
      members: [{ ik: 'A', name: 'Ann', m: 'join', roles: [] }],
      roles: [r('k1', 'Crew', 2), r('k2', 'Fans', 1)],
      channels: [],
    } as unknown as ServerView
    const state = { servers: { [world.room]: view }, me: 'A' }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state)
    Object.assign(place.app.p2pServer, {
      editRole: async (...a: unknown[]) => void calls.push(['update', ...a]),
      createRole: async (...a: unknown[]) => void calls.push(['create', ...a]),
    })
  }
  Object.assign(account.store.getInitialState(), account.store.getState())
  return featureAt(roles, place)
}

placeContract(roles, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no roles', () => {
      const here = seat(world(), [])
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const hosted = kind === 'hostedServer'
  const open = (calls: unknown[][] = []) => {
    const here = seat(world(), calls)
    if (isUnsupported(here)) throw new Error(here.line)
    return here
  }

  test('only the hosted role editor sends a two-factor requirement', () => {
    const calls: unknown[][] = []
    const here = open(calls)
    expect(!!here.setRequiresTotp).toBe(hosted)
    if (hosted) {
      here.setRequiresTotp?.('1', true)
      expect(calls).toEqual([['update', world().server, 1, { requires_totp: true }]])
    }
  })

  test('the roles come in rank order with @everyone, and a rename goes to the side', () => {
    const calls: unknown[][] = []
    const here = open(calls)
    const s = here.state.get()
    expect(here.state.get()).toBe(s)
    expect([...s.fixed, ...s.movable].map(r => r.name)).toEqual(['Crew', 'Fans'])
    expect(s.everyone).not.toBeNull()
    expect(s.owners === null).toBe(hosted)
    const key = [...s.fixed, ...s.movable][1].key
    here.rename(key, 'Friends')
    expect(calls[0].slice(0, 3)).toEqual(
      hosted ? ['update', world().server, 2] : ['update', world().room, 'k2']
    )
  })

  test('one sender role changes at a time, including a deliberate clear', async () => {
    const calls: unknown[][] = []
    const here = open(calls)
    const s = here.state.get()
    const key = [...s.fixed, ...s.movable][0].key
    expect(await here.setTimer('missing', 300)).toContain('role')
    for (const seconds of [300, 0] as const) expect(await here.setTimer(key, seconds)).toBeNull()
    expect(calls).toEqual(
      [300, 0].map(seconds =>
        hosted
          ? ['timer', world().server, 'role', 1, seconds]
          : ['update', world().room, 'k1', { disappear_seconds: seconds }, true]
      )
    )
  })

  test('a cold role editor waits for the permission rules before reading the roles', async () => {
    open()
    const { account, app, place } = world().ann
    unload()
    try {
      expect(
        renderToStaticMarkup(
          <AccountProvider session={account}>
            <P2pProvider identity={app}>
              <RolesSection place={place} />
            </P2pProvider>
          </AccountProvider>
        )
      ).toBe('')
    } finally {
      await loadPerms()
    }
  })

  test('one section draws either side', () => {
    open()
    const { account, app, place } = world().ann
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <RolesSection place={place} />
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('data-roles-section')
    expect(html).toContain('Messages sent by members of this role')
    expect(html.match(/data-message-timer="role"/g)).toHaveLength(2)
    expect(html).toContain('shortest timer')
    expect(html).toContain('data-role="Crew"')
    expect(html).toContain('Allow anyone to mention this role')
    expect(html.includes('Needs two-factor')).toBe(hosted)
    if (hosted) {
      expect(html).toMatch(
        /aria-describedby="([^"]+)"[^>]*>[^]*?Needs two-factor<[^]*?id="\1"[^>]*>Members without two-factor/
      )
    }
    expect(html.match(/data-role-looks[^>]*flex-wrap/g)).toHaveLength(2)
    expect(html).toMatch(
      /grid-cols-\[repeat\(auto-fill,[^>]+><label[^>]*><span[^>]*><input[^>]+type="checkbox"/
    )
    if (place.kind === 'p2pRoom') expect(html).toContain('1 member')
    expect(html).toContain('data-role="@everyone"')
  })
})
