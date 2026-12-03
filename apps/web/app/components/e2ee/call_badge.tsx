'use client'

import { Lock, LockOpen } from 'lucide-react'
import { useStore } from '../../lib/client/react'
import { ASK_UNVERIFIED } from '../../lib/e2ee/call_mode'
import { WAITING_FOR_KEYS } from '../../lib/e2ee/frame_keys'
import { handleName } from '../../lib/names'
import { Inset, Row } from '../layout'
import { Name } from '../name'

// The mode of the DM call in `dm`, shown only from a verified signed frame.
export function CallModeMark({ dm }: { dm: number }) {
  const call = useStore(s => (s.e2ee.call?.dm === dm ? s.e2ee.call : null))
  if (!call || call.mode === 'legacy' || call.ring === 'ask_unverified') return null
  const on = call.mode === 'e2ee'
  const Icon = on ? Lock : LockOpen
  return (
    <Inset
      as="span"
      pad="2xs"
      inset="bar"
      title={on ? 'End-to-end encrypted call' : 'This call is not end-to-end encrypted'}
      look={`rounded text-3xs leading-none font-bold whitespace-nowrap ${
        on
          ? 'bg-primary-container text-on-primary-container'
          : 'bg-surface-container-highest text-on-surface-variant'
      }`}
      place="shrink-0"
    >
      <Row as="span" gap="2xs" data-call-mode={call.mode}>
        <Icon size={10} aria-hidden />
        {on ? 'Encrypted' : 'Not encrypted'}
      </Row>
    </Inset>
  )
}

// What the DM call in `dm` waits on or can't check.
export function CallNotices({ dm }: { dm: number }) {
  const call = useStore(s => (s.e2ee.call?.dm === dm ? s.e2ee.call : null))
  if (!call) return null
  const lines = [
    ...(call.plainBy.length
      ? [
          <span key="p" data-call-plain>
            This call is not end-to-end encrypted (because of{' '}
            {call.plainBy.map((u, i) => (
              <span key={u}>
                {i > 0 && ', '}
                <Name of={handleName(u)} />
              </span>
            ))}
            )
          </span>,
        ]
      : []),
    ...(call.again ? [<span key="g">This call is end-to-end encrypted again</span>] : []),
    ...(call.waiting ? [<span key="w">{WAITING_FOR_KEYS}</span>] : []),
    ...(call.ring === 'ask_unverified' ? [<span key="a">{ASK_UNVERIFIED}</span>] : []),
    ...call.unverified.map(u => (
      <span key={`u:${u}`}>
        Media from <Name of={handleName(u)} /> can&apos;t be verified
      </span>
    )),
  ]
  if (!lines.length) return null
  return (
    <Inset as="div" pad="xs" inset="bar" look="text-xs text-on-surface-variant" data-call-notice>
      {lines}
    </Inset>
  )
}
