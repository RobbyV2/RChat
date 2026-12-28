import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LetterSources } from '../../components/letters/letter_sources'
import { PeerComposer } from '../../components/p2p/p2p_letter_composer'
import { PeerLetterMessage } from '../../components/p2p/p2p_letters'
import { P2pHome } from '../../components/p2p/p2p_home'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import { blank } from '../p2p/contacts'
import { removeP2pDb } from '../p2p/db'
import { keyId, newKeyPair } from '../p2p/keys'
import { LOCAL } from '../p2p/limits'
import { PeerLetters } from '../p2p/letters/adapter'
import { LetterMailbox } from '../letters/mailbox'
import { address } from '../p2p/letters/objects'
import { Hub, makeNode } from './p2p_net'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

test('the Letters tab separates hosted and peer identities, and the composer offers only mutual contacts', async () => {
  const account = testAccount('hosted')
  const app = createPeerFixture(account, 'hosted')
  const p = await makeNode(new Hub(), 'Travel')
  const letters = new PeerLetters({ ...p, perMinute: LOCAL.sync.pushPerMin })
  const key = () => keyId(newKeyPair().pk)
  const contact = { ...blank(key(), 1), name: 'Friend', state: 'mutual' as const }
  const state = {
    ...app.useP2p.getState(),
    account: 'hosted',
    me: p.node.ik,
    ik: p.node.ik,
    enabled: true,
    name: p.node.name,
    contacts: [
      contact,
      { ...contact, ik: key(), name: 'Stranger', state: 'incoming' as const },
      { ...contact, ik: key(), name: 'Blocked', state: 'blocked' as const },
    ],
  }
  app.useP2p.setState(state)
  Object.assign(app.useP2p.getInitialState(), state)
  try {
    const home = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <P2pHome onMenu={() => {}} />
        </P2pProvider>
      </AccountProvider>
    )
    expect(home).toContain('P2P letters')
    const sources = renderToStaticMarkup(
      <AccountProvider session={account}>
        <LetterSources>Hosted letters</LetterSources>
      </AccountProvider>
    )
    expect(sources).toContain('Travel')
    expect(sources).toContain('Hosted letters')
    const compose = () =>
      renderToStaticMarkup(
        <AccountProvider session={account}>
          <P2pProvider identity={app}>
            <PeerComposer
              letters={letters}
              owner={p.node.ik}
              close={() => {}}
              sent={() => {}}
              initial={null}
            />
          </P2pProvider>
        </AccountProvider>
      )
    const html = compose()
    expect(html).toContain('Travel')
    expect(html).toContain('Friend')
    expect(html).toContain(address(contact.ik))
    expect(html).not.toContain('Stranger')
    expect(html).not.toContain('Blocked')
    expect(html).not.toContain('hosted@')
    expect(html).toContain('Cc / Bcc')
    expect(html).toContain('30 days')
    expect(html).toContain('Send P2P letter')
    expect(html).toContain('aria-label="Record voice message"')
    const quote = {
      source: 'selected',
      author: address(contact.ik),
      body: 'Selected private text',
      ts: 20,
      subject: 'Itinerary',
      files: [{ name: 'private-file.txt', size: 7, root: 'hash' }],
    }
    const preview = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <PeerComposer
            letters={letters}
            owner={p.node.ik}
            close={() => {}}
            sent={() => {}}
            initial={null}
            snapshot={{
              cid: 'original',
              quotes: [{ ...quote, source: 'older', body: 'Unselected earlier text' }, quote],
            }}
          />
        </P2pProvider>
      </AccountProvider>
    )
    expect(preview).toContain('Fwd: Itinerary')
    expect(preview).toContain('Include earlier messages')
    expect(preview).toContain('Include files')
    expect(preview).toContain('Selected private text')
    expect(preview).not.toContain('Unselected earlier text')
    expect(preview).not.toContain('private-file.txt')
    expect(preview).not.toContain('Record voice message')
    expect(preview).not.toContain('checked=""')
    const box = new LetterMailbox()
    const ownAddress = address(p.node.ik)
    const { cid } = box.send(address(contact.ik), {
      to: [ownAddress],
      cc: [],
      bcc: [],
      subject: 'A new conversation',
      body: 'Cover message',
    })
    const conversation = box.view(ownAddress, cid)!
    const view = {
      conversation,
      deliveries: [],
      files: new Map(),
      thread: {
        owner: p.node.ik,
        cid,
        latest: cid,
        at: 21,
        count: 1,
        unread: 0,
        sent: false,
        folder: 'inbox' as const,
      },
    }
    const card = (request: boolean, removed = false) =>
      renderToStaticMarkup(
        <AccountProvider session={account}>
          <P2pProvider identity={app}>
            <PeerLetterMessage
              view={view}
              answer={() => {}}
              forward={() => {}}
              node={{
                ...conversation.nodes[0],
                request,
                removed,
                snapshots: [{ ...quote, files: [] }],
              }}
            />
          </P2pProvider>
        </AccountProvider>
      )
    expect(card(false)).toContain('Written by')
    expect(card(false)).toContain('Selected private text')
    expect(card(true)).not.toContain('Selected private text')
    expect(card(true)).not.toContain('Forward')
    expect(card(false, true)).not.toContain('Cover message')
    account.store.setState(s => ({
      settings: { ...s.settings, asset_uploads: false, p2p_attachments: false },
    }))
    expect(compose()).not.toContain('Record voice message')
    app.useP2p.setState({ enabled: false })
    const disabled = renderToStaticMarkup(
      <AccountProvider session={account}>
        <LetterSources>Hosted letters</LetterSources>
      </AccountProvider>
    )
    expect(disabled).toBe('Hosted letters')
  } finally {
    letters.stop()
    p.node.stop()
    p.store.close()
    await removeP2pDb(p.db)
  }
})
