'use client'
import { Timer } from 'lucide-react'
import { clock, slowInterval } from '../lib/slowmode'
import { Tooltip } from './tooltip'
import { Row } from './layout'

export function SlowNotice({
  seconds,
  exempt,
  left,
}: {
  seconds: number
  exempt: boolean
  left: number
}) {
  if (!seconds && !left) return null
  const text = left
    ? `Slow mode: ${clock(left)}`
    : exempt
      ? "Slow mode is on (you're exempt)"
      : 'Slow mode is on'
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
        place="ml-auto shrink-0"
        look="tabular-nums"
      >
        <Timer aria-hidden size={14} />
        <span role={left ? 'timer' : undefined}>{text}</span>
      </Row>
    </Tooltip>
  )
}
