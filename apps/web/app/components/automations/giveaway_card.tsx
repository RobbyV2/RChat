'use client'

import { Fragment, useEffect } from 'react'
import { Check, Trophy } from 'lucide-react'
import { END, ENTER, LEAVE, REROLL, type Giveaway } from '../../lib/giveaway'
import type { AutomationsAt } from '../../lib/place/automations'
import { useLive } from '../../lib/place/react'
import { time } from '../../lib/platform/time'
import { Button } from '../controls'
import { Row, Surface } from '../layout'
import { Name } from '../name'

// The original post carries the prize, number of winners and deadline. Entry status and
// manager actions belong only to the current viewer. An ended post can still be rerolled.
export function GiveawayCard({
  draw,
  at,
  busy,
  disabled,
  press,
  refresh,
}: {
  draw: Giveaway
  at: AutomationsAt
  busy: boolean
  disabled: string | null
  press: (cid: string) => void
  refresh: () => void
}) {
  const manages = useLive(at.manages)
  useEffect(() => {
    // Hosted results arrive as edits. Peer rerolls are signed presses on the original post.
    if (disabled || (at.side === 'hosted' && draw.round > 0)) return
    return time().every(10_000, refresh)
  }, [at.side, disabled, draw.round, refresh])
  return (
    <Surface data-giveaway tone="low" pad="sm" gap="sm" look="wrap-anywhere">
      <Row gap="sm" wrap look="text-sm">
        <Row gap="xs">
          <Trophy size={16} aria-hidden className="shrink-0" />
          <span aria-live="polite">{draw.count} entered</span>
        </Row>
        {draw.entered && (
          <Row gap="2xs">
            <Check size={14} aria-hidden />
            Entered
          </Row>
        )}
        {draw.closed &&
          (draw.round === 0 ? (
            <span>Drawing winners…</span>
          ) : (
            <span>
              Draw {draw.round} ·{' '}
              {draw.winners.length
                ? draw.winners.map((winner, i) => (
                    <Fragment key={winner}>
                      {i ? ', ' : ''}
                      <Name of={at.ownerName(winner)} />
                    </Fragment>
                  ))
                : 'No eligible entrants left.'}
            </span>
          ))}
      </Row>
      {disabled ? (
        <p className="text-sm text-on-surface-variant">{disabled}</p>
      ) : (
        (!draw.closed || (manages && draw.round > 0)) && (
          <Row gap="xs" wrap>
            {!draw.closed && (
              <Button
                size="sm"
                variant={draw.entered ? 'text' : 'filled'}
                disabled={busy}
                onClick={() => press(draw.entered ? LEAVE : ENTER)}
              >
                {draw.entered ? 'Leave' : 'Enter'}
              </Button>
            )}
            {manages && (
              <Button size="sm" disabled={busy} onClick={() => press(draw.closed ? REROLL : END)}>
                {draw.closed ? 'Reroll' : 'End now'}
              </Button>
            )}
          </Row>
        )
      )}
      {at.side === 'p2p' && (
        <p className="text-xs text-on-surface-variant">From entries this device has received.</p>
      )}
      {draw.seed && (
        <details className="text-xs text-on-surface-variant">
          <summary>Draw seed</summary>
          <code className="break-all select-all">{draw.seed}</code>
        </details>
      )}
    </Surface>
  )
}
