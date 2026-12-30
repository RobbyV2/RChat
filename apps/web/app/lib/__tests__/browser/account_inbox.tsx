import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { registerAppActions } from '../../actions'
import { ContextMenu } from '../../../components/context_menu'
import { Button } from '../../../components/controls'
import { reader } from './reader'
import { InboxButton, InboxHost, InboxPanel } from '../../../components/inbox'
import { LettersPage } from '../../../components/letters/letters_page'
import { AccountProvider } from '../../client/react'
import { addAccount, addInstance } from '../../client/book'
import { client } from '../../client/client'
import { AccountSession } from '../../client/session'
import { endpointsFrom, InstanceConnection } from '../../instances'
import { Secret } from '../../secret'

const shown = client.shown()
const owner = new AccountSession(new InstanceConnection(endpointsFrom('https://owner.test', null)))

const emptyInbox = location.search === '?empty'
const withNotices = location.search === '?notices'
if (emptyInbox) {
  const { origin } = owner.conn
  let book = addInstance(client.book.getState(), { origin, id: 'owner', name: 'Reader' })
  for (const username of [reader.username, 'second'])
    book = addAccount(
      book,
      origin,
      {
        username,
        display: null,
        avatar: null,
        connect: false,
        identities: [],
        added: 1,
      },
      null
    )
  client.book.setState(book)
}

registerAppActions()
for (const account of [owner, shown])
  account.store.setState(state => ({
    me: reader,
    guest: false,
    token: Secret.of(account === owner ? 'owner-fixture' : 'shown-fixture'),
    settings: { ...state.settings, scheduled_messages: true },
  }))

if (location.hash === '#letters') client.show(owner, 'none')
if (location.search === '?sources' && location.hash === '#letters') {
  owner.store.setState(s => ({ settings: { ...s.settings, p2p: true } }))
  owner.identities.setAccount(reader.username)
  owner.identities.get()!.useP2p.setState({
    enabled: true,
    account: reader.username,
    name: 'Travel',
    me: 'travel-identity',
    reader: true,
  })
}

if (withNotices)
  owner.store.setState({
    onlyYou: {
      loaded: true,
      items: {
        1: {
          id: 1,
          created_at: 1,
          channel_id: 1,
          server: 'garden',
          text: 'Welcome to the garden',
          kind: 'automation',
          seen: false,
          jump: null,
          spans: null,
        },
      },
    },
  })

function Fixture() {
  const [session, setSession] = useState(owner)
  return (
    <AccountProvider session={session}>
      {location.hash === '#letters' ? (
        <LettersPage />
      ) : emptyInbox || withNotices ? (
        <>
          <InboxButton />
          <InboxHost />
        </>
      ) : (
        <>
          <Button onClick={() => setSession(shown)}>Switch account</Button>
          <InboxPanel />
        </>
      )}
      <ContextMenu />
    </AccountProvider>
  )
}
createRoot(document.body.appendChild(document.createElement('main'))).render(<Fixture />)
