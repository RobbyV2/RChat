'use client'

import { AppWindow, CalendarDays, Hash, Volume2 } from 'lucide-react'
import type { Live } from '../../lib/place/live'
import type { AppTiles } from '../../lib/server_browser/apps'
import { Refreshed } from '../loaded'
import { VoiceAvatars } from '../voice_avatars'
import { useLive } from '../../lib/place/react'
import type { PreviewSchedule } from '../../lib/server_browser/events'
import { parseLayout, visibleBlocks, type VisibleBlock } from '../../lib/server_browser/preview'
import { sizeOf, type BlockSize } from '../../lib/server_browser/size'
import { useMask, useStore } from '../../lib/store'
import { LinkButton } from '../controls'
import { Covered } from '../covered'
import { Grid, Row, Stack } from '../layout'

const number = new Intl.NumberFormat(undefined, { notation: 'compact' })

type Jump = (id: string) => void

const span = (size: BlockSize) => (size === 'small' ? 'col-span-1 min-w-0' : 'col-span-2 min-w-0')

function NextEvent({
  schedule,
  size,
  jump,
}: {
  schedule: PreviewSchedule
  size: BlockSize
  jump?: Jump
}) {
  const event = useLive(schedule)
  if (!event) return null
  const start = new Date(event.startsAt * 1000)
  const title = (
    <Row as="span" gap="2xs" place="min-w-0">
      <CalendarDays size={14} aria-hidden className="shrink-0" />
      <Covered what="preview" dir="auto" look="truncate">
        {event.title}
      </Covered>
    </Row>
  )
  return (
    <Stack as="span" gap="2xs" place={span(size)}>
      {jump ? (
        <LinkButton
          place="relative pointer-events-auto self-start max-w-full"
          onClick={() => {
            if (schedule.get() === event) jump(event.channel)
          }}
        >
          {title}
        </LinkButton>
      ) : (
        title
      )}
      <time dateTime={start.toISOString()} className="text-xs">
        {start.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })}
      </time>
    </Stack>
  )
}

function Snippet({ line }: { line: Live<string | null> }) {
  const text = useLive(line)
  return text ? (
    <Covered what="preview" dir="auto" look="line-clamp-2 break-words text-xs">
      {text}
    </Covered>
  ) : null
}

function FeaturedApp({
  apps,
  app,
  size,
  open,
}: {
  apps: AppTiles
  app: number
  size: BlockSize
  open?: (id: number) => void
}) {
  const load = useLive(apps)
  const mask = useMask()
  return (
    <Refreshed load={load} known={[]}>
      {(tiles, notice) => {
        if (notice) return null
        const tile = tiles.find(t => t.id === app)
        if (!tile) return null
        const label = (
          <Row as="span" gap="xs" place="min-w-0">
            <AppWindow size={15} aria-hidden className="shrink-0" />
            <Covered what="title" look="truncate" dir="auto">
              {mask(tile.title)}
            </Covered>
          </Row>
        )
        return (
          <Stack as="span" gap="none" place={span(size)}>
            {open ? (
              <LinkButton
                place="relative pointer-events-auto self-start max-w-full"
                onClick={() => {
                  if (apps.get() === load) open(tile.id)
                }}
              >
                {label}
              </LinkButton>
            ) : (
              label
            )}
          </Stack>
        )
      }}
    </Refreshed>
  )
}

function Block({
  value,
  jump,
}: {
  value: Exclude<VisibleBlock, { kind: 'events' | 'app' }>
  jump?: Jump
}) {
  switch (value.kind) {
    case 'about':
    case 'note':
      return (
        <Covered what="about" dir="auto" look="line-clamp-2 break-words text-sm">
          {value.text}
        </Covered>
      )
    case 'channel': {
      const Symbol = value.voice ? Volume2 : Hash
      const label = (
        <Row as="span" gap="2xs" place="min-w-0">
          <Symbol size={14} aria-hidden className="shrink-0" />
          <Covered what="channel" dir="auto" look="truncate">
            {value.name}
          </Covered>
        </Row>
      )
      return (
        <>
          {jump ? (
            <LinkButton
              place="relative pointer-events-auto self-start max-w-full"
              onClick={() => jump(value.id)}
            >
              {label}
            </LinkButton>
          ) : (
            label
          )}
          {value.snippet && <Snippet line={value.snippet} />}
        </>
      )
    }
    case 'topics':
      return (
        <Covered what="preview" dir="auto" look="line-clamp-2 break-words text-xs">
          {value.tags.join(' · ')}
        </Covered>
      )
    case 'members':
      return (
        <span>
          {number.format(value.count)} {value.count === 1 ? 'member' : 'members'}
        </span>
      )
    case 'online':
      return <span>{number.format(value.count)} online</span>
    case 'voice':
      return (
        <Row as="span" wrap gap="xs">
          {value.speakers && <VoiceAvatars {...value.speakers} limit={3} />}
          <span>{number.format(value.count)} in voice</span>
        </Row>
      )
  }
}

export function Blocks({
  blocks,
  jump,
  openApp,
}: {
  blocks: readonly VisibleBlock[]
  jump?: Jump
  openApp?: (id: number) => void
}) {
  if (!blocks.length) return null
  return (
    <Grid
      as="span"
      cols={2}
      gap="xs"
      ink="muted"
      text="sm"
      place="min-w-0 w-full"
      look="empty:hidden"
    >
      {blocks.map(b =>
        b.kind === 'events' ? (
          <NextEvent key={b.kind} size={sizeOf(b)} schedule={b.schedule} jump={jump} />
        ) : b.kind === 'app' ? (
          <FeaturedApp key={b.kind} size={sizeOf(b)} apps={b.apps} app={b.app} open={openApp} />
        ) : (
          <Stack
            as="span"
            key={b.kind === 'channel' ? 'channel/' + b.id : b.kind}
            gap="none"
            place={span(sizeOf(b))}
          >
            <Block value={b} jump={jump} />
          </Stack>
        )
      )}
    </Grid>
  )
}

// Invites never draw from a member's cached card or channel list. Even when a
// remote host sends a full layout we render only its valid public sections.
export function InviteBlocks({
  layout,
  description,
}: {
  layout: unknown
  description: string | null
}) {
  const streamer = useStore(s => s.streamer)
  const mask = useMask()
  const safe = layout == null ? null : parseLayout(layout)
  if (streamer || !safe) return null
  const facts = { description, channels: new Map(), counts: null, voice: 0 }
  return <Blocks blocks={visibleBlocks(safe, facts, 'invite', mask)} />
}
