'use client'

import { Button } from './controls'
import { Row } from './layout'
import { Note } from './ui'

// Whether a channel's rules copy its category's, with the button that makes them copy again.
// `peer`: a P2P server's channel.
export function SyncLine({
  category,
  synced,
  onSync,
  peer = false,
}: {
  category: string
  synced: boolean
  onSync: () => void
  peer?: boolean
}) {
  return (
    <Row {...(peer ? { 'data-p2p-sync': '' } : { 'data-sync': '' })} gap="sm" wrap>
      <span className="min-w-0 grow basis-40 text-xs wrap-anywhere text-on-surface-variant">
        {synced
          ? `Synced with ${category}. Changing a rule here stops it.`
          : `Not synced with ${category}.`}
      </span>
      {!synced && (
        <Button type="button" onClick={onSync}>
          Sync now
        </Button>
      )}
    </Row>
  )
}

// How many channels a category's rules reach.
export function SyncedNote({ count }: { count: number }) {
  return (
    <Note>
      {count === 1 ? 'Applies to 1 synced channel.' : `Applies to ${count} synced channels.`}
    </Note>
  )
}
