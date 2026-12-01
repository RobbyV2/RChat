'use client'
import { MicOff, Video, VolumeX } from 'lucide-react'
import { voiceStatusText, type VoiceStatus } from '../lib/voice_status'
import { Row } from './layout'
import { muteBadgeLook, tooltipText } from '../lib/controls'

// A voice member's mic and sound icons: in sidebar rows (`row`), or on a grid tile's name pill
// (`tile`), where a forced mute keeps its red badge.
export function VoiceStatusIcons({
  status,
  self,
  size,
  variant,
  camera = false,
}: {
  status: VoiceStatus
  self: boolean
  size: number
  variant: 'row' | 'tile'
  camera?: boolean
}) {
  const text = voiceStatusText(status, self)
  if (!camera && text.mic === null && text.sound === null) return null
  const tile = variant === 'tile'
  const forced = status.mic === 'forced'
  const mic = tile
    ? forced
      ? muteBadgeLook
      : ''
    : forced
      ? 'text-mute-fg'
      : 'text-on-surface-variant'
  const sound = tile ? '' : 'text-on-surface-variant'
  const stroke = tile ? 2.5 : 2
  return (
    <Row as="span" gap="2xs" place="shrink-0" data-voice-status>
      {camera && (
        <span
          role="img"
          {...tooltipText('Camera on')}
          aria-label="Camera on"
          className="flex shrink-0 text-on-surface-variant"
        >
          <Video size={size} strokeWidth={stroke} aria-hidden />
        </span>
      )}
      {text.mic !== null && (
        <span
          role="img"
          {...tooltipText(text.mic)}
          aria-label={text.mic}
          className={`flex shrink-0 ${mic}`}
        >
          <MicOff size={size} strokeWidth={stroke} aria-hidden />
        </span>
      )}
      {text.sound !== null && (
        <span
          role="img"
          {...tooltipText(text.sound)}
          aria-label={text.sound}
          className={`flex shrink-0 ${sound}`}
        >
          <VolumeX size={size} strokeWidth={stroke} aria-hidden />
        </span>
      )}
    </Row>
  )
}
