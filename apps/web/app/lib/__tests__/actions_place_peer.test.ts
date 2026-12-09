import { afterEach, beforeAll, expect, test } from 'bun:test'
import { paletteCtx } from '../actions/ctx'
import { registerAppActions } from '../actions/index'
import { actionById, isAvailable } from '../actions/registry'
import { useStore } from '../store'
import { shownPeer } from './shown_peer'

const initial = useStore.getState()
const p2pInitial = shownPeer().useP2p.getState()

beforeAll(registerAppActions)
afterEach(() => {
  useStore.setState(initial, true)
  shownPeer().useP2p.setState(p2pInitial, true)
})

const ROOM = 'R'.repeat(43)
const open = (id: string) => isAvailable(actionById(id)!, paletteCtx(useStore.getState()))

test('select, pins and threads act on the open P2P conversation through the hosted commands', () => {
  const app = shownPeer()
  expect(open('select')).toBe(false)
  app.useP2p.setState({
    home: true,
    chat: {
      room: ROOM,
      peer: 'A'.repeat(43),
      messages: [],
      more: false,
      loading: false,
      readSeq: 0,
      missed: [],
    },
  } as never)
  expect(['select', 'pins', 'open_threads'].map(open)).toEqual([true, true, true])
  const calls: string[] = []
  const real = { openPins: app.p2pDm.openPins, openThreads: app.p2pDm.openThreads }
  Object.assign(app.p2pDm, {
    openPins: async () => void calls.push('pins'),
    openThreads: () => void calls.push('threads'),
  })
  try {
    const ctx = paletteCtx(useStore.getState())
    void actionById('pins')!.run(ctx, {})
    void actionById('open_threads')!.run(ctx, {})
    void actionById('select')!.run(ctx, {})
    expect(calls).toEqual(['pins', 'threads'])
    expect(useStore.getState().selection?.scope).toContain(ROOM)
  } finally {
    Object.assign(app.p2pDm, real)
    useStore.getState().exitSelection()
  }
})
