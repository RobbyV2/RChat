import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PeerTimeoutBadge } from '../../components/timeout_dialog'
import { MemberCard } from '../../components/p2p/p2p_server_roles'
import { AccountProvider } from '../client/react'
import { P } from '../p2p/state'
import type { MemberView } from '../p2p/server'
import { seedPeer } from './helpers/peer_place'
import { createPeerFixture, peerServerView } from './peer_fixture'
import { testAccount } from './test_account'

test('the badge of a P2P member shows only while the timeout runs', () => {
  const on = renderToStaticMarkup(
    <PeerTimeoutBadge m={{ timeoutUntil: Date.now() + 90_000, timeoutReason: 'spam' }} />
  )
  expect(on).toContain('Timed out, ')
  expect(on).toContain('Reason: spam')
  expect(renderToStaticMarkup(<PeerTimeoutBadge m={{ timeoutUntil: Date.now() - 1 }} />)).toBe('')
  expect(renderToStaticMarkup(<PeerTimeoutBadge m={{}} />)).toBe('')
})

test('the P2P member card shows the badge to those who may time members out, and to the member', () => {
  const account = testAccount('mod')
  const peer = createPeerFixture(account, 'mod')
  const card = (me: string, perms: number) => {
    const member: MemberView = {
      ik: 'U',
      name: 'Una',
      m: 'join',
      owner: false,
      online: false,
      contact: false,
      below: false,
      waits: false,
      myInvite: false,
      unban: false,
      roles: [],
      top: null,
      timeoutUntil: Date.now() + 60_000,
    }
    const room = peerServerView('room', 'owner', { perms, members: [member] })
    seedPeer(peer, { me, servers: { room } })
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <MemberCard room="room" ik="U" />
      </AccountProvider>
    )
  }
  expect(card('M', P.TimeoutMembers)).toContain('Timed out, ')
  expect(card('U', 0)).toContain('Timed out, ')
  expect(card('V', 0)).not.toContain('Timed out, ')
})
