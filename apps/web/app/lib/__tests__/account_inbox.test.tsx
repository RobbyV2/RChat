import { createPeerFixture } from './peer_fixture'
import { peerBadge } from './helpers/peer_badge'
import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { InboxButton } from '../../components/inbox'
import { client } from '../client/client'
import { AccountProvider } from '../client/react'
import { testAccount } from './test_account'

test('the inbox bell renders counts from its nearest provider', () => {
  const a = testAccount('a')
  const b = testAccount('b')
  const shown = client.shown
  try {
    client.shown = () => a
    peerBadge(createPeerFixture(a, 'a'), 7)
    peerBadge(createPeerFixture(b, 'b'), 3)
    expect(renderToStaticMarkup(<InboxButton />)).toContain('aria-label="Inbox, 7 notifications"')
    expect(
      renderToStaticMarkup(
        <AccountProvider session={b}>
          <InboxButton />
        </AccountProvider>
      )
    ).toContain('aria-label="Inbox, 3 notifications"')
  } finally {
    client.shown = shown
  }
})

test('badge subscribers follow identities through replacement, removal and disposal', () => {
  const account = testAccount('a')
  const { inbox, identities } = account
  const counts: number[] = []
  const off = inbox.subscribeCounts(() => counts.push(inbox.adapterCounts()))
  try {
    const first = createPeerFixture(account, 'a')
    peerBadge(first, 3)
    expect(counts.at(-1)).toBe(3)
    identities.setAccount(null)
    expect(counts.at(-1)).toBe(0)
    identities.setAccount('a')
    const second = identities.get()!
    peerBadge(second, 4)
    expect(counts.at(-1)).toBe(4)
    const length = counts.length
    peerBadge(first, 6)
    expect(counts.length).toBe(length)
    inbox.dispose()
    expect(counts.at(-1)).toBe(0)
    const disposed = counts.length
    peerBadge(second, 7)
    expect(counts.length).toBe(disposed)
  } finally {
    off()
  }
})
