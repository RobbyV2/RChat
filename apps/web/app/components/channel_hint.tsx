import { topicLine } from '../lib/topic'
import { Covered } from './covered'
import { Masked } from './ui'

// A channel name and optional topic for its hover card and touch menu. Links stay plain in this preview.
export function channelHint(
  name: string,
  own: boolean,
  hiding: boolean,
  topic?: string,
  reason?: string | null
) {
  if (hiding) return reason ?? null
  const label = (
    <Covered what="channel" look="wrap-anywhere">
      <Masked text={name} own={own} />
    </Covered>
  )
  const line = topicLine(topic ?? '')
  if (!line && !reason) return label
  return (
    <span className="block min-w-0 text-start">
      <strong className="block font-semibold">{label}</strong>
      {line && (
        <Covered what="about" look="line-clamp-4 wrap-anywhere">
          <Masked text={line} />
        </Covered>
      )}
      {reason && <span className="block">{reason}</span>}
    </span>
  )
}
