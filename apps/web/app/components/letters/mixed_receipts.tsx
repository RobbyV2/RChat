'use client'

import { useSyncExternalStore } from 'react'
import { contactLabel, type Carriers } from '../../lib/letters/mixed_contacts'
import { bytesOf } from '../../lib/p2p/canonical'
import { blind, peerIdOf } from '../../lib/p2p/letters/objects'
import type { LetterNode } from '../../lib/letters/types'
import { Loaded, useRequest } from '../loaded'
import { Name } from '../name'

const labels = {
  waiting: 'Waiting for',
  sent: 'Sent to',
  expired: 'Couldn’t deliver to',
  unsupported: 'Unsupported by',
}

// The account's own devices keep these acknowledgements. Receipts and their
// destination keys never go through the hosted API, even on the sender's copy.
export function useCarrierReceipts(carriers: Carriers, cid: string) {
  const live = carriers.flatMap(c => {
    const letters = c.app.p2p.letters()
    return letters ? [{ letters, owner: c.owner }] : []
  })
  const snapshot = () =>
    live.map(({ owner, letters }) => owner + ':' + letters.revision()).join(',')
  const stamp = useSyncExternalStore(
    notify => {
      const off = live.map(({ letters }) => letters.subscribe(notify))
      return () => off.forEach(stop => stop())
    },
    snapshot,
    snapshot
  )
  return useRequest(
    async () =>
      (await Promise.all(live.map(({ letters, owner }) => letters.carried(owner, cid)))).flat(),
    [cid, stamp]
  )
}

export function CarrierReceipts({
  carriers,
  node,
  receipts,
}: {
  carriers: Carriers
  node: LetterNode
  receipts: ReturnType<typeof useCarrierReceipts>
}) {
  if (node.via !== 'author' || !node.mixedSalt || node.request || node.removed || node.hidden)
    return null
  const salt = bytesOf(node.mixedSalt, 16)
  if (!salt) return null
  return (
    <Loaded load={receipts} skeleton={null} empty={null} hold={false} what="peer delivery status">
      {rows =>
        rows
          .filter(
            r =>
              r.id === node.id &&
              r.author === node.author &&
              node[r.via]?.includes('p2p~' + blind(salt, peerIdOf(r.peer)))
          )
          .map(r => (
            <span key={r.peer} className="text-xs text-on-surface-variant">
              {r.via === 'bcc' ? 'Bcc · ' : ''}
              {labels[r.status]} <Name of={contactLabel(r.peer, carriers)} />
            </span>
          ))
      }
    </Loaded>
  )
}
