import { createRoot } from 'react-dom/client'
import {
  AppRouterContext,
  type AppRouterInstance,
} from 'next/dist/shared/lib/app-router-context.shared-runtime'
import { MessagePane } from '../../../components/message_pane'
import { MotionHost } from '../../../components/motion_host'
import { AccountProvider } from '../../client/react'
import { client } from '../../client/client'
import { loadPermissionRules } from '../../perms_load'
import type { Message } from '../../types'
import { reader } from './reader'

await loadPermissionRules()
const account = client.shown()
const friend = { ...reader, username: 'avery', display_name: 'Avery' }
const count = Number(new URLSearchParams(location.search).get('rows') ?? 240)
const message = (id: number): Message => ({
  id,
  channel_id: null,
  dm_id: 1,
  thread_root_id: null,
  author: id % 4 < 2 ? reader : friend,
  content:
    id +
    ' **Day trip**. Let’s meet at the station at 9.' +
    (id % 3 === 0
      ? ' The route along the waterfront is longer, but it has an _excellent_ café.'
      : ''),
  created_at: 1_800_000_000 + id * 10,
  reply_count: id % 9 === 0 ? 3 : 0,
  reactions: id % 5 === 0 ? [{ emoji: '👍', count: 2, me: true, first_at: 1 }] : [],
  media: null,
  embeds: [],
  kind: 'user',
  call: null,
  edited_at: null,
  expires_at: null,
  forward: null,
  pin_message_id: null,
  pinned_at: null,
  poll: null,
  reply_to: null,
  webhook: null,
})
account.store.setState({
  me: reader,
  view: { kind: 'dm', dmId: 1 },
  messages: { d1: Array.from({ length: count }, (_, i) => message(i + 21)) },
  dms: [
    {
      id: 1,
      other: friend,
      is_self: false,
      closed: false,
      friend: true,
      last_message_at: null,
      last_message_id: null,
      seal: { forced: false, on: false },
    },
  ],
})

// Replace the rows while scrolled back. Their order and sizes change independently.
document.addEventListener('prepend-chat-page', () => {
  account.store.setState(s => ({
    messages: {
      d1: [...Array.from({ length: 20 }, (_, i) => message(i + 1)), ...s.messages.d1],
    },
  }))
})

createRoot(document.body.appendChild(document.createElement('div'))).render(
  <AppRouterContext.Provider value={{} as AppRouterInstance}>
    <AccountProvider session={account}>
      <MotionHost />
      <div className="flex h-app">
        <MessagePane onMenu={() => {}} onMembers={() => {}} />
      </div>
    </AccountProvider>
  </AppRouterContext.Provider>
)
