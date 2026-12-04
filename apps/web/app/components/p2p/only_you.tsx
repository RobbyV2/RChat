'use client'

import { useMemo } from 'react'
import { useP2pApp, useP2p } from '../../lib/client/p2p_react'
import { OnlyYouRow } from '../only_you'

const NONE: readonly never[] = []

// The replies only you see at the end of a P2P channel, from the `notify` actions of its
// server's automations on what you did, worked out on this device.
export function RoomOnlyYou({ room, ch }: { room: string; ch: string }) {
  const identity = useP2pApp()
  const kept = useP2p(s => s.onlyYou[room] ?? NONE)
  const rows = useMemo(() => kept.filter(n => n.channel === ch).slice(-20), [kept, ch])
  if (!identity || !rows.length) return null
  return (
    <>
      {rows.map(n => (
        <OnlyYouRow
          key={n.id}
          text={n.text}
          from={<span className="min-w-0 truncate">{n.from}</span>}
          onDismiss={() => identity.p2pServer.dismissOnlyYou(room, n.id)}
        />
      ))}
    </>
  )
}
