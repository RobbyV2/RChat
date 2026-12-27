'use client'

import {
  Bell,
  CheckCheck,
  Folder,
  BellOff,
  Ellipsis,
  Eye,
  EyeOff,
  Pencil,
  Pin,
  PinOff,
  Server,
} from 'lucide-react'
import { useId, useState, type KeyboardEvent } from 'react'
import { useAccount } from '../../lib/client/react'
import { labelWith, accountLabel, serverCalled } from '../../lib/names'
import type { AboutGlyph } from '../../lib/place/about'
import type { BrowserCard } from '../../lib/server_browser/source'
import { longPress } from '../context_menu'
import { Button, CardButton, IconButton } from '../controls'
import { Covered } from '../covered'
import { Inset, Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { AboutIcon } from '../about_icon'
import { PingBadge } from '../ping_badge'
import { ProfileBanner } from '../profile_banner'
import { Blocks } from './blocks'
import { FolderPicker, Reorder } from './organize'

export function PreviewIcon({ glyph }: { glyph: AboutGlyph | null }) {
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
  position,
  total,
  order,
}: CardProps & {
  order?: { previous?: BrowserCard; next?: BrowserCard }
  position: number
  total: number
  keyDown(event: KeyboardEvent<HTMLButtonElement>): void
}) {
  const [organizing, organize] = useState(false)
  const [remoteActions, toggleRemote] = useState(false)
  const menu = (x: number, y: number) => {
    if (card.source === 'remote') toggleRemote(open => !open)
    else card.menu(x, y, <Actions card={card} failure={failure} />)
  }
  const heading = useId()
  return (
    <Surface
      as="li"
      tone="low"
      pad="xs"
      radius="xl"
      border
      aria-posinset={position + 1}
      aria-setsize={total}
    >
      <Inset pad="md" place="relative grow">
        {/* Keep featured channels independently focusable, outside the card button. */}
        <CardButton
          pad="none"
          place="absolute inset-0 w-full h-full"
          aria-labelledby={heading}
          onClick={() => card.open()}
          data-server-card={position}
          onKeyDown={keyDown}
          {...longPress(menu)}
        >
          <span className="sr-only">Open server</span>
        </CardButton>
        <Stack gap="md" place="relative min-w-0 pointer-events-none">
          {card.banner && <ProfileBanner background={card.banner} size="xs" rounded />}
          <Row id={heading} gap="sm">
            <PreviewIcon glyph={card.glyph} />
            <Stack as="span" gap="2xs" place="min-w-0 flex-1">
              <Name of={serverCalled(card.title, true)} fit="line" look="font-semibold text-base" />
              <Row as="span" gap="xs" text="xs" ink="muted">
                {card.source === 'peer' && <span className="shrink-0">P2P</span>}
                {card.source === 'remote' && (
                  <Covered what="address" look="truncate">
                    {card.instance}
                  </Covered>
                )}
                <Name of={accountLabel(card.account)} fit="line" />
              </Row>
            </Stack>
            {card.pings > 0 ? (
              <PingBadge count={card.pings} />
            ) : card.unread ? (
              <span className="text-xs font-medium text-primary">Unread</span>
            ) : null}
          </Row>
          <Blocks blocks={card.blocks} jump={card.open} openApp={card.openApp} />
        </Stack>
      </Inset>
      <Row gap="2xs" text="xs" ink="muted" wrap>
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
        {card.quick && (
          <>
            {(card.unread || card.pings > 0) && (
              <IconButton
                icon={CheckCheck}
                size="sm"
                label="Mark as read"
                onClick={() => card.quick?.('read')}
              />
            )}
            <IconButton
              icon={card.muted ? BellOff : Bell}
              size="sm"
              tone={card.muted ? 'primary' : 'plain'}
              label={card.muted ? 'Unmute server' : 'Mute server until I turn it back on'}
              pressed={card.muted}
              onClick={() => card.quick?.('mute')}
            />
          </>
        )}
        {card.muted && <span>Muted</span>}
        {card.organize && (
          <IconButton
            icon={Folder}
            size="sm"
            label="Organize folders"
            pressed={organizing}
            onClick={() => organize(open => !open)}
          />
        )}
        {card.folder && (
          <Covered what="place" look="truncate">
            {card.folder.name}
          </Covered>
        )}
        <Row gap="2xs" place="ml-auto shrink-0">
          {card.editPreview && (
            <IconButton
              icon={Pencil}
              size="sm"
              label={labelWith`Edit preview for ${card.title}`}
              onClick={card.editPreview}
            />
          )}
          <IconButton
            icon={Ellipsis}
            size="sm"
            label={labelWith`Actions for ${card.title}`}
            onClick={e => {
              const box = e.currentTarget.getBoundingClientRect()
              menu(box.left, box.bottom)
            }}
          />
        </Row>
      </Row>
      {order && <Reorder card={card} {...order} failure={failure} />}
      {organizing && card.organize && <FolderPicker card={card} close={() => organize(false)} />}
      {remoteActions && card.source === 'remote' && <Actions card={card} failure={failure} />}
    </Surface>
  )
}
