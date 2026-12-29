'use client'

import { useId, useLayoutEffect, useRef, useState } from 'react'
import {
  profileRetroButtons,
  RETRO_MIN_W,
  serverRetroButtons,
  viewerOffset,
  type ProfileFacts,
  type ServerFacts,
} from '../../lib/fx/retro_buttons'
import { notAName } from '../../lib/names'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { RetroButton } from './retro_button'
import '../../vintage.css'
import '../../retro_button.css'

type Facts = { kind: 'profile'; profile: ProfileFacts } | { kind: 'server'; server: ServerFacts }

// At narrow widths keep two rows. The button faces can grow when only text zooms.
export const wallCapacity = (width: number, gap: number, face: number) =>
  width >= 600
    ? Infinity
    : 2 * Math.max(1, Math.floor((width + gap) / (Math.max(RETRO_MIN_W, face) + gap)))

// The facts come from the open card. No user label, role, badge or image URL is a prop.
export function RetroButtonWall(props: Facts & { vintage: boolean; moments: boolean }) {
  const all =
    props.kind === 'profile'
      ? profileRetroButtons(props.profile, viewerOffset)
      : serverRetroButtons(props.server, viewerOffset)
  const buttons = props.moments ? all : all.filter(b => b.id !== 'cake')
  const [expanded, expand] = useState(false)
  const [capacity, setCapacity] = useState(Infinity)
  const wall = useRef<HTMLElement>(null)
  const heading = useId()
  const list = useId()
  const more = props.vintage ? 0 : Math.max(0, buttons.length - capacity)

  useLayoutEffect(() => {
    const node = wall.current
    if (!node || props.vintage) return
    const measure = () => {
      const gap = Number.parseFloat(getComputedStyle(node).columnGap) || 0
      const face = Math.max(
        RETRO_MIN_W,
        ...Array.from(node.children, item => item.getBoundingClientRect().width)
      )
      setCapacity(wallCapacity(node.clientWidth, gap, face))
    }
    measure()
    if (typeof ResizeObserver !== 'function') {
      window.addEventListener('resize', measure)
      return () => window.removeEventListener('resize', measure)
    }
    const observer = new ResizeObserver(measure)
    observer.observe(node)
    for (const child of node.children) observer.observe(child)
    return () => observer.disconnect()
  }, [props.vintage, buttons.length, props.kind])

  return (
    <Stack as="section" aria-labelledby={heading} gap="xs" data-web-buttons="">
      <Row gap="xs" wrap lineGap="none">
        <h3
          id={heading}
          className="text-xs font-medium tracking-wide wrap-anywhere text-on-surface-variant uppercase"
        >
          Web buttons
        </h3>
        {more > 0 && (
          <Button
            place="ml-auto"
            aria-controls={list}
            aria-expanded={expanded}
            label={notAName(expanded ? 'Show fewer web buttons' : `Show ${more} more web buttons`)}
            onClick={() => expand(!expanded)}
          >
            {expanded ? 'Show fewer' : `+${more}`}
          </Button>
        )}
      </Row>
      <Surface pad={props.vintage ? 'xs' : 'none'} tone="plain" radius="none" look="retro-wall">
        <Row
          ref={wall}
          id={list}
          role="list"
          aria-labelledby={heading}
          gap="2xs"
          wrap
          align="stretch"
          place="relative"
        >
          {buttons.map((button, i) => {
            // Keep every face measurable so the widest one leaving the visible
            // rows cannot change the capacity again and cause a resize loop.
            const hidden = !expanded && i >= buttons.length - more
            return (
              <Row
                role="listitem"
                key={button.id}
                gap="none"
                align="stretch"
                aria-hidden={hidden || undefined}
                place={
                  hidden ? 'absolute top-0 left-0 invisible pointer-events-none w-fit' : 'shrink-0'
                }
              >
                <RetroButton button={button} />
              </Row>
            )
          })}
        </Row>
      </Surface>
    </Stack>
  )
}
