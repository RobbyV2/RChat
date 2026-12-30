import { createRoot } from 'react-dom/client'
import { ContextMenu } from '../../../components/context_menu'
import P2pLetters from '../../../components/p2p/p2p_letters'
import { registerAppActions } from '../../actions'
import { client } from '../../client/client'
import { P2pProvider } from '../../client/p2p_react'
import { AccountProvider } from '../../client/react'
import type { PeerLetters } from '../../p2p/letters/adapter'
import { reader } from './reader'

registerAppActions()
const account = client.shown()
account.store.setState(s => ({ me: reader, guest: false, settings: { ...s.settings, p2p: true } }))
account.identities.setAccount(reader.username)
const app = account.identities.get()!
const owner = 'travel'
app.useP2p.setState({ account: reader.username, enabled: true, me: owner, name: 'Travel' })

// Only the writer adapter is simulated. A change publishes a revision immediately,
// just like the local store, even if there are more selected copies to file.
const writes: string[] = []
let lists = 0
let reads = 0
let held: ReturnType<typeof Promise.withResolvers<void>> | null = null
let refuse: string | null = null
function mailbox(prefix: string) {
  let revision = 0
  const listeners = new Set<() => void>()
  const items: Awaited<ReturnType<PeerLetters['list']>> = [
    'Trip',
    'Maps',
    'Budget',
    'Stranger',
  ].map((topic, i) => ({
    owner,
    cid: String(i),
    latest: String(i),
    author: 'alex@example.net',
    subject: prefix + topic,
    snippet: 'Private mail preview',
    count: 1,
    at: 1797200000 - i,
    sent: i === 0,
    unread: 1,
    folder: i === 3 ? 'requests' : 'inbox',
    request:
      i === 3
        ? { id: String(i), author: 'unknown', source: 'unknown', accepted: false }
        : undefined,
  }))
  const adapter: Pick<PeerLetters, 'list' | 'get' | 'subscribe' | 'revision' | 'update'> = {
    list: async () => {
      lists++
      return structuredClone(items)
    },
    get: async cid => {
      reads++
      const item = items.find(row => row.cid === cid)!
      return {
        thread: structuredClone(item),
        conversation: {
          cid,
          subject: item.subject,
          nodes: [],
          roots: [],
          leaves: [],
          branches: [],
          participants: [],
          youLeft: false,
        },
        files: new Map(),
        deliveries: [],
      }
    },
    revision: () => revision,
    subscribe: change => {
      listeners.add(change)
      return () => listeners.delete(change)
    },
    async update(cid, operation) {
      const item = items.find(row => row.cid === cid)
      if (!item || item.request) throw new Error('Unexpected letter')
      writes.push(prefix + operation + cid)
      if (held) await held.promise
      if (cid === refuse) {
        refuse = null
        throw new Error('Write failed')
      }
      switch (operation) {
        case 'read':
          item.unread = 0
          break
        case 'archive':
        case 'trash':
          item.folder = operation
          break
        case 'restore':
          item.folder = 'inbox'
          break
        case 'pin':
        case 'unpin':
          item.pinned = operation === 'pin'
          break
        case 'mute':
        case 'unmute':
          item.muted = operation === 'mute'
          break
        default:
          throw new Error('Unexpected operation')
      }
      revision++
      for (const changed of listeners) changed()
    },
  }
  return adapter as PeerLetters
}
let adapter = mailbox('')
app.p2p.letters = () => adapter
const controls = {
  state: () => ({ writes, lists, reads }),
  refuseOnce(cid: string) {
    refuse = cid
  },
  hold() {
    held = Promise.withResolvers<void>()
  },
  replace() {
    adapter = mailbox('Replacement ')
    app.useP2p.setState({ name: 'New writer' })
  },
  finish() {
    held?.resolve()
    held = null
  },
}
declare global {
  interface Window {
    peerLetters: typeof controls
  }
}
window.peerLetters = controls

createRoot(document.body.appendChild(document.createElement('main'))).render(
  <AccountProvider session={account}>
    <P2pProvider identity={app}>
      <P2pLetters expanded />
      <ContextMenu />
    </P2pProvider>
  </AccountProvider>
)
