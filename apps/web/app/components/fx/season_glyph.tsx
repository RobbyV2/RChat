'use client'

import { caughtUpGlyph, emptyAccent, type Accent } from '../../lib/fx/moments'
import { emptyArea } from '../../lib/fx/program'
import { notAName } from '../../lib/names'
import { IconButton } from '../controls'
import { Row } from '../layout'
import { useFx, useFxHost } from './fx_layer'

export function AccentLine({ accent, replay }: { accent: Accent; replay?: () => void }) {
  return (
    <Row gap="xs" justify="center" wrap>
      {replay && accent.replay ? (
        <IconButton glyph={accent.glyph} label={notAName(accent.replay)} onClick={replay} />
      ) : (
        <span aria-hidden="true" className="font-emoji text-xl">
          {accent.glyph}
        </span>
      )}
      {accent.line && <p className="text-sm text-on-surface-variant">{accent.line}</p>}
    </Row>
  )
}

export function SeasonGlyph() {
  const fx = useFx()
  const host = useFxHost()
  if (!host || !fx || !emptyArea(host.handle.area)) return null
  const { handle } = host
  const seasonsOn = handle.enabled('seasons')
  const momentsOn = handle.enabled('moments')
  const { active, day } = fx.tab.today()
  if (handle.area === 'caught_up' && momentsOn) {
    const glyph = caughtUpGlyph(active, seasonsOn, day)
    return (
      <IconButton
        label="Play a small celebration"
        glyph={glyph}
        onClick={() => handle.play({ kind: 'moments', effect: 'sparkles' })}
      />
    )
  }
  const accent = emptyAccent({ active, seasonsOn, momentsOn, now: new Date(fx.tab.clock.now()) })
  return (
    accent && (
      <AccentLine accent={accent} replay={host.rain ? () => handle.maybeRain(true) : undefined} />
    )
  )
}
