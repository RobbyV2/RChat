import { afterEach, beforeAll, expect, test } from 'bun:test'
import { ctxFor } from '../actions/ctx'
import { registerAppActions } from '../actions/index'
import { menuItems } from '../actions/menu'
import { ROUTE_LABEL } from '../call_choice'
import { useStore } from '../store'
import { shownPeer } from './shown_peer'

const initial = useStore.getState()
beforeAll(registerAppActions)
afterEach(() => useStore.setState(initial, true))

test("a P2P contact's call menu offers the direct route only, from the rows a DM's menu has", async () => {
  const app = shownPeer()
  const started: unknown[][] = []
  const real = app.p2pCall.start
  app.p2pCall.start = (async (...a: unknown[]) => void started.push(a)) as never
  try {
    const items = menuItems(
      ctxFor(useStore.getState(), { kind: 'p2p_call', peer: 'IK', video: false }, 'menu')
    )
    expect(items.map(i => i.label)).toEqual([ROUTE_LABEL.p2p])
    expect(items[0].checked).toBe(true)
    items[0].action?.()
    await Promise.resolve()
    expect(started).toEqual([['IK', false, undefined]])
  } finally {
    app.p2pCall.start = real
  }
})
