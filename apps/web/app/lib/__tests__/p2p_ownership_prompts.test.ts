import { expect, test } from 'bun:test'
import { RULES_TEXT_ONLY } from '../p2p/acl/rules'
import { b64u, randomBytes } from '../p2p/canonical'
import { keyId, newKeyPair } from '../p2p/keys'
import { LOCAL } from '../p2p/limits'
import type { ServerCtx } from '../p2p/server/context'
import { answerCoOwner, onBundle } from '../p2p/server/emit'
import { answerTransfer, onTransfer } from '../p2p/server/transfer'
import type { Session } from '../p2p/session'
import { ManualClock } from './p2p_net'

for (const kind of ['transfer', 'co-owner']) {
  test(kind + ' prompts survive the prior connection closing and its timeout', async () => {
    const clock = new ManualClock()
    const pair = () => ({ ik: newKeyPair(), dk: newKeyPair() })
    const owner = pair()
    const member = pair()
    const from = keyId(owner.ik.pk)
    const cx = {
      clock,
      me: keyId(member.ik.pk),
      coAsks: new Map(),
      xferAsks: new Map(),
      changed: () => {},
      local: LOCAL,
      sumOf: () => ({ owners: [from] }),
      myMembership: () => 'join',
      deps: { node: { author: () => member, contact: () => ({ state: 'mutual' }) } },
    } as unknown as ServerCtx
    const pending = kind === 'transfer' ? cx.xferAsks : cx.coAsks
    const room = b64u(randomBytes(16))
    const g = {
      rules: RULES_TEXT_ONLY,
      nonce: room,
      everyone_bits: 0,
      name: 'Club',
      owners: [owner, member].map(p => ({ ik: keyId(p.ik.pk), dk: keyId(p.dk.pk) })),
    }
    const replies: unknown[] = []
    const connection = () => {
      const listeners = new Set<() => void>()
      const session = {
        remote: { ik: from },
        onClose(fn: () => void) {
          listeners.add(fn)
          return () => listeners.delete(fn)
        },
        send: async (frame: unknown) => replies.push(frame),
      } as unknown as Session
      const ask = () =>
        kind === 'transfer'
          ? onTransfer(cx, { t: 'gxfer', room }, session, 'take')
          : onBundle(cx, { t: 'gbundle', room, g }, session)
      return { session, ask, listeners }
    }
    const first = connection()
    first.ask()
    expect(pending.size).toBe(1)
    const [key] = pending.keys()
    const [lateClose] = first.listeners
    await clock.advance(1000)
    const next = connection()
    next.ask()
    lateClose()
    expect(pending.get(key)?.s).toBe(next.session)
    await clock.advance(LOCAL.server.coOwnerMs - 1000)
    expect(pending.get(key)?.s).toBe(next.session)
    expect(first.listeners.size).toBe(0)
    if (kind === 'transfer') await answerTransfer(cx, key, false)
    else answerCoOwner(cx, key, false)
    expect(pending.size).toBe(0)
    expect(next.listeners.size).toBe(0)
    expect(replies).toHaveLength(1)
    next.ask()
    await clock.advance(LOCAL.server.coOwnerMs)
    expect(pending.size).toBe(0)
    expect(next.listeners.size).toBe(0)
  })
}
