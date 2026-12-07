import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { InboxNotices } from '../../components/only_you'
import { client } from '../client/client'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import { peerServerView } from './helpers/server_view'
import { shownPeer } from './shown_peer'

const ROOM = 'R'.repeat(43)

afterEach(() => {
  shownPeer().useP2p.setState({ onlyYou: {}, servers: {} })
})

const render = () => {
  const app = shownPeer()
  return renderToStaticMarkup(
    <AccountProvider session={client.shown()}>
      <P2pProvider identity={app}>
        <InboxNotices />
      </P2pProvider>
    </AccountProvider>
  )
}

test("a P2P server's replies only you see reach the inbox with the server's name", () => {
  const app = shownPeer()
  client.shown().store.setState({ onlyYou: { items: {}, loaded: true } })
  expect(render()).toBe('')
  const state = {
    servers: { [ROOM]: peerServerView(ROOM, 'B', { name: 'Harbor' }) },
    onlyYou: {
      [ROOM]: [
        { id: 'n1', channel: 'c1', text: 'Your post waits for review', from: 'Gate', at: 1 },
      ],
    },
  }
  app.useP2p.setState(state as never)
  Object.assign(app.useP2p.getInitialState(), state)
  const html = render()
  expect(html).toContain('data-inbox-notices')
  expect(html).toContain('Your post waits for review')
  expect(html).toContain('Harbor')
  expect(html).toContain('streamer')
  expect(html).toContain('>Open<')
  expect(html).toContain('>Dismiss<')
})
