import { expect, test } from 'bun:test'
import { loaded, unload } from '../p2p/core_load'
import { numbering } from '../p2p/shown_message'
import { ensureP2pCore } from './helpers/p2p_core'

test('an empty room can open its settings before the peer module is loaded', async () => {
  const wasLoaded = loaded()
  unload()
  try {
    expect(numbering([])).toEqual(new Map<string, number>())
    expect(loaded()).toBe(false)
  } finally {
    if (wasLoaded) await ensureP2pCore()
  }
})
