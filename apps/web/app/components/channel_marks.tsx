'use client'

import { Clock, Lock } from 'lucide-react'
import { slowTitle } from '../lib/slowmode'

// The lock beside a channel only some members see.
export function PrivateMark({ size = 14, muted = false }: { size?: number; muted?: boolean }) {
  return (
    <span
      title="Private channel"
      aria-label="Private channel"
      role="img"
      className={muted ? 'flex shrink-0 text-on-surface-variant' : 'flex shrink-0'}
    >
      <Lock size={size} />
    </span>
  )
}

// The clock beside a channel in slow mode, saying how long its members wait.
export function SlowMark({ seconds, peer = false }: { seconds: number; peer?: boolean }) {
  return (
    <span
      {...(peer ? { 'data-p2p-slow': '' } : {})}
      title={slowTitle(seconds)}
      aria-label={slowTitle(seconds)}
      role="img"
      className="flex shrink-0 text-on-surface-variant"
    >
      <Clock size={16} />
    </span>
  )
}
