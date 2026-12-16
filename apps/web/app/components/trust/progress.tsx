'use client'

import { useMedia } from '../../lib/use_media'

const LABEL = 'Checking this device'
const percentOf = (progress: number) => Math.min(100, Math.max(0, Math.round(progress * 100)))

// How far a check is, as a thin bar under a form's button.
export function CheckBar({ progress }: { progress: number }) {
  const percent = percentOf(progress)
  return (
    <div
      role="progressbar"
      aria-label={LABEL}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={percent}
      className="h-1 w-full overflow-hidden rounded-full bg-surface-container-highest"
    >
      <div className="h-full rounded-full bg-primary" style={{ width: `${percent}%` }} />
    </div>
  )
}

const R = 8
const AROUND = 2 * Math.PI * R

// How far a check is, as a ring; with reduced motion, the percentage.
export function CheckRing({ progress }: { progress: number }) {
  const still = useMedia('(prefers-reduced-motion: reduce)')
  const percent = percentOf(progress)
  const bar = {
    role: 'progressbar',
    'aria-label': LABEL,
    'aria-valuemin': 0,
    'aria-valuemax': 100,
    'aria-valuenow': percent,
  } as const
  if (still)
    return (
      <span {...bar} className="shrink-0 text-xs tabular-nums text-on-surface-variant">
        {percent}%
      </span>
    )
  return (
    <svg {...bar} viewBox="0 0 20 20" width={20} height={20} className="shrink-0 text-primary">
      <circle
        cx={10}
        cy={10}
        r={R}
        fill="none"
        strokeWidth={3}
        stroke="currentColor"
        className="opacity-25"
      />
      <circle
        cx={10}
        cy={10}
        r={R}
        fill="none"
        strokeWidth={3}
        stroke="currentColor"
        strokeLinecap="round"
        strokeDasharray={AROUND}
        strokeDashoffset={AROUND * (1 - percent / 100)}
        transform="rotate(-90 10 10)"
      />
    </svg>
  )
}
