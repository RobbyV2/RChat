'use client'

import { useP2p, useP2pApp, withP2pIdentity } from '../../lib/client/p2p_react'
import { viewCan } from '../../lib/p2p/roles'
import type { ServerView } from '../../lib/p2p/server'
import { P } from '../../lib/p2p/state'
import { Row, Stack, Surface } from '../layout'

// What a P2P server's new members get of what was said before they joined.
function HistoryBody({ v }: { v: ServerView }) {
  const { p2pServer } = useP2pApp()!

  const edit = viewCan(v, P.ManageServer)
  return (
    <Stack gap="md">
      {(
        [
          ['shared', 'Everything', 'New members get earlier messages from members who have them.'],
          [
            'joined',
            'From when they joined',
            'Members send new members only what came after their join.',
          ],
        ] as const
      ).map(([vis, label, hint]) => (
        <Surface as="label" key={vis} pad="md" tone="base" radius="lg">
          <Row as="span" gap="md" align="baseline">
            <input
              type="radio"
              name="p2p-history"
              checked={v.history === vis}
              disabled={!edit}
              onChange={() => void p2pServer.setHistory(v.id, vis)}
            />
            <Stack as="span" gap="none">
              <span className="text-sm font-medium">{label}</span>
              <span className="text-xs text-on-surface-variant">{hint}</span>
            </Stack>
          </Row>
        </Surface>
      ))}
      <p className="text-xs text-on-surface-variant">
        Members keep to this. Anyone who is in the server can still pass on what they can read.
      </p>
    </Stack>
  )
}

function P2pHistoryBody({ room }: { room: string }) {
  const v = useP2p(s => s.servers[room])
  return v ? <HistoryBody v={v} /> : null
}

export const P2pHistory = withP2pIdentity(P2pHistoryBody)
