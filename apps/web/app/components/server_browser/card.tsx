'use client'

import { BellOff, Ellipsis, Eye, EyeOff, Hash, Pin, PinOff, Server, Volume2 } from 'lucide-react'
import type { KeyboardEvent } from 'react'
import { useAccount } from '../../lib/client/react'
import { labelWith, accountLabel, serverCalled } from '../../lib/names'
import type { AboutGlyph } from '../../lib/place/about'
import type { VisibleBlock } from '../../lib/server_browser/preview'
import type { BrowserCard } from '../../lib/server_browser/source'
import { longPress } from '../context_menu'
import { Button, CardButton, IconButton } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { AboutIcon } from '../about_icon'
import { PingBadge } from '../ping_badge'

function Icon({ glyph }: { glyph: AboutGlyph | null }) {
  return (
    <Surface
      as="span"
      pad="none"
      tone="high"
      radius="lg"
      align="center"
      justify="center"
      aria-hidden
      place="size-10 shrink-0 overflow-hidden"
    >
      {glyph ? <AboutIcon glyph={glyph} /> : <Server size={18} />}
    </Surface>
  )
}

const number = new Intl.NumberFormat(undefined, { notation: 'compact' })

function Block({ value }: { value: VisibleBlock }) {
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
      return (
        <Row as="span" gap="2xs" place="min-w-0">
          <Symbol size={14} aria-hidden className="shrink-0" />
          <Covered what="channel" dir="auto" look="truncate">
            {value.name}
          </Covered>
        </Row>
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
      return <span>{number.format(value.count)} in voice</span>
  }
}

export function Blocks({ blocks }: { blocks: readonly VisibleBlock[] }) {
  if (!blocks.length) return null
  return (
    <Stack as="span" gap="xs" ink="muted" text="sm" place="min-w-0">
      {blocks.map(b => (
        <Block key={b.kind === 'channel' ? 'channel/' + b.id : b.kind} value={b} />
      ))}
    </Stack>
  )
}

interface CardProps {
  card: BrowserCard
  failure(message: string | null): void
}

function Actions({ card, failure }: CardProps) {
  const account = useAccount()
  function change(mark: 'pinned' | 'hidden') {
    account.store.getState().closeContextMenu()
    failure(card.mark(mark, !card[mark]))
  }
  return (
    <Row gap="xs" wrap>
      {!card.hidden && (
        <Button icon={card.pinned ? PinOff : Pin} variant="text" onClick={() => change('pinned')}>
          {card.pinned ? 'Unpin' : 'Pin to top'}
        </Button>
      )}
      <Button icon={card.hidden ? Eye : EyeOff} variant="text" onClick={() => change('hidden')}>
        {card.hidden ? 'Show in browser' : 'Hide from browser'}
      </Button>
    </Row>
  )
}

export function Card({
  card,
  failure,
  keyDown,
}: CardProps & { keyDown(event: KeyboardEvent<HTMLButtonElement>): void }) {
  const menu = (x: number, y: number) => card.menu(x, y, <Actions card={card} failure={failure} />)
  return (
    <Surface
      as="li"
      tone="low"
      pad="xs"
      radius="xl"
      border
      at={{ contentVisibility: 'auto', containIntrinsicHeight: 'auto 12rem' }}
    >
      <CardButton
        pad="md"
        place="grow w-full"
        onClick={() => card.open()}
        data-server-card=""
        onKeyDown={keyDown}
        {...longPress(menu)}
      >
        <Stack as="span" gap="md" place="flex-1 min-w-0 self-start">
          <Row as="span" gap="sm">
            <Icon glyph={card.glyph} />
            <Stack as="span" gap="2xs" place="min-w-0 flex-1">
              <Name of={serverCalled(card.title, true)} fit="line" look="font-semibold text-base" />
              <Row as="span" gap="xs" text="xs" ink="muted">
                {card.source === 'peer' && <span className="shrink-0">P2P</span>}
                <Name of={accountLabel(card.account)} fit="line" />
              </Row>
            </Stack>
            {card.pings > 0 ? (
              <PingBadge count={card.pings} />
            ) : card.unread ? (
              <span className="text-xs font-medium text-primary">Unread</span>
            ) : null}
          </Row>
          <Blocks blocks={card.blocks} />
        </Stack>
      </CardButton>
      <Row gap="2xs" text="xs" ink="muted">
        <IconButton
          size="sm"
          icon={card.hidden ? Eye : Pin}
          label={card.hidden ? 'Show in browser' : card.pinned ? 'Unpin' : 'Pin to top'}
          tone={card.pinned ? 'primary' : 'plain'}
          pressed={card.hidden ? undefined : card.pinned}
          onClick={() =>
            failure(card.mark(card.hidden ? 'hidden' : 'pinned', !card.hidden && !card.pinned))
          }
        />
        {card.muted && (
          <Row as="span" gap="2xs">
            <BellOff size={14} aria-hidden />
            Muted
          </Row>
        )}
        {card.folder && (
          <Covered what="place" look="truncate">
            {card.folder.name}
          </Covered>
        )}
        <IconButton
          icon={Ellipsis}
          size="sm"
          place="ml-auto"
          label={labelWith`Actions for ${card.title}`}
          onClick={e => {
            const box = e.currentTarget.getBoundingClientRect()
            menu(box.left, box.bottom)
          }}
        />
      </Row>
    </Surface>
  )
}
