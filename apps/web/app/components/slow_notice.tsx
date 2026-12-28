'use client'
import { Timer } from 'lucide-react'
import { clock, slowInterval } from '../lib/slowmode'
import { Tooltip } from './tooltip'
import { Row } from './layout'

export function SlowNotice({
  seconds,
  exempt,
  left,
  typing = false,
}: {
  seconds: number
  exempt: boolean
  left: number
  typing?: boolean
}) {
  if (!seconds && !left) return null
  const text = left ? 'Slow mode:' : exempt ? "Slow mode is on (you're exempt)" : 'Slow mode is on'
  const interval =
    seconds > 0
      ? `Members can send one message every ${slowInterval(seconds)}.`
      : 'Wait before sending another message.'
  return (
    <Tooltip content={interval}>
      <Row
        as="span"
        tabIndex={0}
        data-slow-notice=""
        data-slow-left={left ? '' : undefined}
        gap="2xs"
        place="ml-auto min-w-0"
        look={typing ? 'max-w-1/2 tabular-nums' : 'tabular-nums'}
      >
        <Timer aria-hidden size={14} className="shrink-0" />
        <span className="truncate">{text}</span>
        {left > 0 && (
          <span role="timer" className="shrink-0">
            {clock(left)}
          </span>
        )}
      </Row>
    </Tooltip>
  )
}
