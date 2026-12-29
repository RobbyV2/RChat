'use client'

import { useMemo } from 'react'
import { useP2pApp, useP2p } from '../../lib/client/p2p_react'
import { SHOWN } from '../../lib/only_you'
import { OnlyYouRow } from '../only_you'
import { Masked } from '../ui'

const NONE: readonly never[] = []

// Local automation replies and moderator warnings stay scoped to this room and channel.
export function useRoomReplies(room: string, ch?: string) {
  const identity = useP2pApp()
  const kept = useP2p(s => (ch && s.onlyYou[room]) || NONE)
  return useMemo(() => {
    if (!identity || !ch) return []
    return kept
      .filter(n => n.channel === ch)
      .sort((a, b) => a.at - b.at)
      .slice(-SHOWN)
      .map(n => ({
        key: n.id,
        ts: n.at / 1000,
        body: (
          <OnlyYouRow
            channel
            text={n.text}
            ts={n.at / 1000}
            kind={n.kind}
            from={n.from ? <Masked text={n.from} /> : undefined}
            onDismiss={() => identity.p2pServer.dismissOnlyYou(room, n.id)}
          />
        ),
      }))
  }, [identity, kept, room, ch])
}
