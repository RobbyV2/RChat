import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { registerAppActions } from '../../actions'
import { ContextMenu } from '../../../components/context_menu'
import { Button } from '../../../components/controls'
import { reader } from './reader'
import { InboxPanel } from '../../../components/inbox'
import { AccountProvider } from '../../client/react'
import { client } from '../../client/client'
import { AccountSession } from '../../client/session'
import { endpointsFrom, InstanceConnection } from '../../instances'

const shown = client.shown()
const owner = new AccountSession(new InstanceConnection(endpointsFrom('https://owner.test', null)))

registerAppActions()
for (const account of [owner, shown])
  account.store.setState(state => ({
    me: reader,
    guest: false,
    settings: { ...state.settings, scheduled_messages: true },
  }))

function Fixture() {
  const [session, setSession] = useState(owner)
  return (
    <AccountProvider session={session}>
      <Button onClick={() => setSession(shown)}>Switch account</Button>
      <InboxPanel />
      <ContextMenu />
    </AccountProvider>
  )
}
createRoot(document.body.appendChild(document.createElement('main'))).render(<Fixture />)
