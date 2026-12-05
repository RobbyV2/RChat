import type { InboxAdapter } from '../inbox'
import { createP2pInbox } from '../p2p/inbox_source'
import { defineHolderFeature } from './holder'

export const inboxSource = defineHolderFeature<InboxAdapter>('inboxSource', {
  hostedAccount: ({ account }) => account.inbox.instanceInbox,
  p2pIdentity: ({ app }) => createP2pInbox(app),
})
