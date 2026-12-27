'use client'

import { useSyncExternalStore } from 'react'
import { guestStageOff, liveStage } from '../../lib/hosted_stage'
import type { HostedServer } from '../../lib/place/place'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Row } from '../layout'
import { Masked } from '../ui'

// The channel's live badge comes from voice_stage, independently of access
// to the member-only schedule and of whether the stage was scheduled at all.
export function LiveStageLine({ place, channel }: { place: HostedServer; channel: string }) {
  const { account } = place
  const id = Number(channel)
  const read = () => liveStage(place, id)
  const stage = useSyncExternalStore(
    changed => {
      const off = account.store.subscribe(changed)
      const unwatch = account.viewing.useViewing.subscribe(changed)
      return () => {
        off()
        unwatch()
      }
    },
    read,
    read
  )
  const restriction = () => guestStageOff(account.store.getState(), id)
  const signIn = useSyncExternalStore(account.store.subscribe, restriction, restriction)
  if (!stage) return null
  return (
    <Row gap="xs" wrap aria-live="polite">
      <span className="text-xs font-semibold text-primary">LIVE</span>
      {stage.topic && (
        <Covered what="channel" look="min-w-0 truncate text-sm">
          <Masked text={stage.topic} />
        </Covered>
      )}
      {signIn && (
        <Button
          onClick={() => {
            if (read() && restriction())
              account.store
                .getState()
                .openDialog({ kind: 'add_instance', origin: account.conn.origin })
          }}
        >
          {signIn}
        </Button>
      )}
    </Row>
  )
}
