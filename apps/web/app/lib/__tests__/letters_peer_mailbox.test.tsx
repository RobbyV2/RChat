import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LetterSources } from '../../components/letters/letter_sources'
import P2pLetters, { peerFolderRows, resumePeerDraft } from '../../components/p2p/p2p_letters'
import {
  PeerComposer,
  peerDrafts,
  peerRecipients,
  type PeerDraft,
} from '../../components/p2p/p2p_letter_composer'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import { LetterMailbox } from '../letters/mailbox'
import { accountBridge } from '../letters/mixed_auth'
import { blank } from '../p2p/contacts'
import { removeP2pDb } from '../p2p/db'
import { keyId, newKeyPair } from '../p2p/keys'
import { PeerLetters, type PeerView } from '../p2p/letters/adapter'
import { address } from '../p2p/letters/objects'
import { LOCAL } from '../p2p/limits'
import { own } from './helpers/fixture'
import { seedPeer } from './helpers/peer_place'
import { Hub, makeNode } from './p2p_net'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const key = () => keyId(newKeyPair().pk)
async function fixture() {
  const account = testAccount('alice')
  const app = createPeerFixture(account, 'alice')
  const peer = await makeNode(new Hub(), 'Travel')
  const letters = new PeerLetters({
    ...peer,
    perMinute: LOCAL.sync.pushPerMin,
    mixed: accountBridge(account, 'alice'),
  })
  own(peer, async () => {
    letters.stop()
    peer.node.stop()
    peer.store.close()
    await removeP2pDb(peer.db)
  })
  app.p2p.letters = () => letters
  const owner = peer.node.ik
  const contact = { ...blank(key(), 1), name: 'Alex', state: 'mutual' as const }
  seedPeer(app, {
    account: 'alice',
    me: owner,
    ik: owner,
    enabled: true,
    name: 'Travel',
    contacts: [contact],
  })
  const book = peerDrafts(letters, owner, account.lifetime.sessionMark())
  return { account, app, letters, owner, contact, book }
}
const draft = (): PeerDraft => ({
  id: 'original',
  draft: { to: [], cc: [], bcc: [], subject: 'Itinerary', body: 'Private text' },
  accounts: { to: '', cc: '', bcc: 'discreet@example.net' },
  files: [new File(['local file'], 'personal-file.txt')],
})

test('the expanded mailbox names each identity, labels counts and keeps peer content out of a hosted compose command', async () => {
  const { account, app, owner, book } = await fixture()
  book.put('original', draft())
  const hosted = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <LetterSources expanded accountUnread={4} composeIntent={8}>
          Hosted composer
        </LetterSources>
      </AccountProvider>
    )
  const html = hosted()
  expect(html).toContain('Hosted composer')
  expect(html).toContain('Travel')
  expect(html).toContain(owner.slice(0, 7))
  expect(html).toContain(' unread letters')
  expect(html).not.toContain('discreet')
  expect(html).not.toContain('Private text')
  expect(html).not.toContain('personal-file.txt')
  const peer = (expanded: boolean) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <P2pLetters expanded={expanded} />
        </P2pProvider>
      </AccountProvider>
    )
  const full = peer(true)
  for (const label of [
    'New letter',
    'Search P2P letters',
    'Drafts',
    'Scheduled',
    'Requests',
    'Archive',
    'Unread',
    'Pinned',
    'Letter rules',
  ])
    expect(full).toContain(label)
  expect(full).toContain('@3xl:flex')
  expect(full).toContain('@5xl:flex')
  expect(full.match(/data-mail-drop="[^"]+"/g)).toEqual([
    'data-mail-drop="inbox"',
    'data-mail-drop="archive"',
    'data-mail-drop="trash"',
  ])
  expect(full).not.toContain('discreet')
  expect(full).not.toContain('Private text')
  expect(peer(false)).not.toContain('@5xl:flex')
  expect(peer(false)).not.toContain('data-mail-drop')
  seedPeer(app, { reader: true })
  expect(peer(true)).toContain('Use here')
  expect(peer(true)).not.toContain('New letter')
  seedPeer(app, { reader: false, account: 'another-login' })
  expect(hosted()).toBe('Hosted composer')
})

test('resuming a peer draft keeps files and blind copies in that identity and drops the draft on logout', async () => {
  const { letters, owner, app, account, book, contact } = await fixture()
  const held = draft()
  held.draft.to = [address(contact.ik)]
  book.put(held.id, held)
  const saved = peerDrafts(letters, owner, account.lifetime.sessionMark()).get()[0]
  expect(saved.files[0]).toBe(held.files[0])
  const slot = await resumePeerDraft(letters, saved, () => false)
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <P2pProvider identity={app}>
        <PeerComposer
          letters={letters}
          owner={owner}
          slot={slot}
          initial={slot.initial}
          close={() => {}}
          sent={() => {}}
        />
      </P2pProvider>
    </AccountProvider>
  )
  expect(html).toContain('Account Bcc')
  expect(html).toContain('discreet@example.net')
  expect(html).toContain('personal-file.txt')
  expect(html).toContain('Alex')
  expect(html).toContain('Turn on your account badge')
  expect(html).toContain('Control+Enter Meta+Enter')
  expect(html).toContain('Close and keep draft')
  expect(peerDrafts(letters, key(), account.lifetime.sessionMark()).get()).toHaveLength(0)
  account.lifetime.endSession()
  book.put(held.id, held)
  expect(book.get()).toHaveLength(0)
})

test('a saved forward reopens only a currently held, visible message and never restores file consent', async () => {
  const { owner, letters, contact } = await fixture()
  const box = new LetterMailbox()
  const recipient = address(owner)
  const {
    cid,
    message: { id },
  } = box.send(address(contact.ik), { ...draft().draft, to: [recipient] })
  const conversation = box.view(recipient, cid)!
  const view: PeerView = {
    thread: { owner, cid, latest: id, at: 30, count: 1, unread: 1, sent: false, folder: 'inbox' },
    conversation,
    deliveries: [],
    files: new Map(),
  }
  letters.get = async () => view
  const saved = { ...draft(), files: [], forward: { cid, parent: id } }
  const result = await resumePeerDraft(letters, saved, () => false)
  expect(result.snapshot?.quotes[0].body).toBe('Private text')
  expect(result.snapshot?.includeFiles).toBeUndefined()
  await expect(resumePeerDraft(letters, saved, () => true)).rejects.toThrow('no longer available')
  conversation.nodes[0].removed = true
  await expect(resumePeerDraft(letters, saved, () => false)).rejects.toThrow('no longer available')
  conversation.nodes[0].removed = false
  view.thread.folder = 'trash'
  await expect(resumePeerDraft(letters, saved, () => false)).rejects.toThrow('no longer available')
  const reply = draft()
  reply.mode = 'reply'
  reply.draft = { ...reply.draft, cid, parent: id }
  await expect(resumePeerDraft(letters, reply, () => false)).rejects.toThrow('no longer available')
  view.thread.folder = 'inbox'
  const opened = await resumePeerDraft(letters, reply, () => false)
  expect(opened.initial?.parent).toBe(id)
  reply.draft.parent = 'missing'
  await expect(resumePeerDraft(letters, reply, () => false)).rejects.toThrow('no longer available')
})

test('folder and preview searches include visible contact names, preserve ordering and isolate requests and trash', () => {
  const row = {
    owner: 'own',
    cid: 'one',
    latest: 'first',
    at: 23,
    count: 1,
    unread: 2,
    folder: 'inbox' as const,
    sent: true,
    author: 'peer-id',
    subject: 'Plan',
    snippet: 'Bring the blue folder.',
  }
  const archive = {
    ...row,
    folder: 'archive' as const,
    author: 'alex@example.net',
    cid: 'two',
    pinned: true,
    unread: 0,
  }
  const request = {
    ...row,
    folder: 'requests' as const,
    request: { id: 'r', source: 'someone', author: 'other', accepted: false },
    cid: 'three',
  }
  const trash = { ...row, folder: 'trash' as const, cid: 'four' }
  const all = [archive, row, request, trash]
  const names = new Map([['peer-id', 'Sam']])
  expect(peerFolderRows(all, 'inbox', 'SAM blue', 'unread', names)).toEqual([row])
  expect(peerFolderRows(all, 'archive', 'EXAMPLE.NET', 'pinned', names)).toEqual([archive])
  expect(peerFolderRows(all, 'sent', '', 'all', names)).toEqual([archive, row])
  expect(peerFolderRows(all, 'requests', 'plan', 'all', names)).toEqual([request])
  expect(peerFolderRows(all, 'trash', '', 'all', names)).toEqual([trash])
  expect(peerFolderRows(all, 'inbox', 'peer-id', 'all', names)).toEqual([])
})

test('the account field never interprets a peer key as an account or moves a blind copy to a visible field', () => {
  const peer = address(key())
  const letter = { ...draft().draft, to: [peer] }
  const fields = { to: 'Alex', cc: '', bcc: 'Other@Example.net' }
  expect(peerRecipients(letter, fields, 'instance.test')).toMatchObject({
    to: [peer, 'alex@instance.test'],
    bcc: ['other@example.net'],
  })
  expect(() => peerRecipients(letter, { ...fields, cc: peer }, 'instance.test')).toThrow(
    'account usernames'
  )
  expect(() =>
    peerRecipients(letter, { ...fields, bcc: 'alex@instance.test' }, 'instance.test')
  ).toThrow('only one')
  expect(letter.to).toEqual([peer])
})
