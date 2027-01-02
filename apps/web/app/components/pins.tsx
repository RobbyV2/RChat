'use client'

import { fromLive } from '../lib/load'
import { time } from '../lib/platform/time'
import { Loaded, useLoad } from './loaded'
import { isUnsupported } from '../lib/place/feature'
import { pins as pinsFeature, type Pinned, type Pins, type PinsState } from '../lib/place/pins'
import { useFeature, useLive, usePlace } from '../lib/place/react'
import { useRows } from '../lib/place/use_rows'
import { useRowFlags } from './row_flags'
import { inDm } from '../lib/place/place'
import { useId, useMemo, useRef, type MouseEvent, type ReactNode } from 'react'
import { ChartColumn, CornerDownRight, FileText, Pin, PinOff, type LucideIcon } from 'lucide-react'
import { PreviewSpoiler, RevealChannelPreview } from './preview_reveal'
import { useMediaSrc } from '../lib/media_src'
import { PINS_TITLE } from '../lib/pins'
import { sharedFileNotice } from '../lib/remote/files'
import { useMask, useStore } from '../lib/store'
import { useForwardAccess } from '../lib/forward_access'
import type { Message, MessageMedia } from '../lib/types'
import type { longPress } from './context_menu'
import { LineInset, type LineReactions } from './system_line'
import { IMAGE_EXT, MarkdownMessage } from './markdown_message'
import { ProfileButton } from './profile_card'
import { Button, IconButton, LinkButton } from './controls'
import { Anchored, CloseButton, Masked, PaneCorner, useOwn } from './ui'
import { ShownAvatar, ShownName } from './shown_user'
import { noticeIconCls } from './grouped_row'
import { Name } from './name'
import { useAuthor } from '../lib/place/use_looks'
import { MessageTime } from './timestamp'
import { Row, Stack, Surface, Inset } from './layout'
import { EmptyState } from './layout/panel_list'

function PinsToggle({ pins, narrowHidden }: { pins: Pins; narrowHidden: boolean }) {
  const open = useLive(pins.state).open
  return (
    <IconButton
      icon={Pin}
      label={PINS_TITLE}
      size="lg"
      tone={open ? 'primary' : 'inherit'}
      data-pins-button
      aria-haspopup="dialog"
      aria-expanded={open}
      onClick={() => (open ? pins.close() : pins.open())}
      place={narrowHidden ? '@max-sm:hidden' : undefined}
    />
  )
}

// The header button of the place around it.
export function PinsButton({ narrowHidden = false }: { narrowHidden?: boolean }) {
  const here = useFeature(pinsFeature)
  return isUnsupported(here) ? null : <PinsToggle pins={here} narrowHidden={narrowHidden} />
}

// "alice pinned a message to this channel. See all pinned messages." for the messages of any
// place: `name` as the place shows people, `target` null when the message is gone.
export function PinLine({
  row,
  inner,
  divider,
  press,
  onMenu,
  reactions,
  name,
  place,
  ts,
  target,
}: {
  row: Record<string, string | number>
  inner?: Record<string, string>
  divider: ReactNode
  press?: ReturnType<typeof longPress>
  onMenu?: (x: number, y: number) => void
  reactions?: LineReactions
  name: ReactNode
  place: 'conversation' | 'channel'
  ts: number
  target: string | null
}) {
  const here = useFeature(pinsFeature)
  const pins = isUnsupported(here) ? null : here
  return (
    <div {...row}>
      {divider}
      <LineInset
        {...inner}
        press={press}
        onMenu={onMenu}
        reactions={reactions}
        icon={
          <span className={`${noticeIconCls} text-on-surface-variant`}>
            <Pin size={16} />
          </span>
        }
      >
        <p className="text-message text-on-surface-variant">
          {name} pinned{' '}
          {target !== null && pins ? (
            <LinkButton onClick={() => pins.show(target)} tone="strong">
              a message
            </LinkButton>
          ) : (
            'a message'
          )}{' '}
          to this {place}. See all{' '}
          <LinkButton onClick={() => pins?.open()} tone="strong">
            pinned messages
          </LinkButton>
          . <MessageTime ts={ts} className="text-xs opacity-70" />
        </p>
      </LineInset>
    </div>
  )
}

// The line a pin leaves among the messages, whichever place they are in. `target`: the pinned
// message's key there, null once it is gone.
export function PinNotice({
  m,
  event,
  canReact,
  canUnreact,
  target,
  divider,
  onMenu,
}: LineReactions & {
  event?: string
  target: string | null
  divider: ReactNode
  onMenu: (m: Message, x: number, y: number) => void
}) {
  const place = usePlace()
  const face = useAuthor(m, event)
  const { who } = face
  return (
    <PinLine
      row={{
        'data-row': '',
        'data-mid': m.id,
        ...(event === undefined ? {} : { 'data-event': event }),
      }}
      inner={{ 'data-system': 'pin' }}
      divider={divider}
      onMenu={(x, y) => onMenu(m, x, y)}
      reactions={{ m, canReact, canUnreact }}
      name={
        who.kind === 'account' ? (
          <ProfileButton user={who.person} server={who.server} inline>
            <Name of={face.name} withUsername link look="font-medium text-on-surface" />
          </ProfileButton>
        ) : (
          <Name of={face.name} withUsername look="font-medium text-on-surface" />
        )
      }
      place={place !== null && inDm(place) ? 'conversation' : 'channel'}
      ts={m.created_at}
      target={target}
    />
  )
}

function PinMedia({ m, server }: { m: Message; server: string | null }) {
  const media = m.media
  if (!media) return null
  if (media.removed)
    return (
      <p className="text-xs text-on-surface-variant italic">
        {sharedFileNotice(media) ?? 'Attachment removed'}
      </p>
    )
  const preview = (
    <PinMediaContent media={media} server={server} by={m.webhook ? null : m.author.username} />
  )
  return media.spoiler ? (
    <PreviewSpoiler key={media.id} file>
      {preview}
    </PreviewSpoiler>
  ) : (
    preview
  )
}

function PinMediaContent({
  media,
  server,
  by,
}: {
  media: MessageMedia
  server: string | null
  by: string | null
}) {
  const previews = useStore(s => s.settings.asset_previews)
  const image = media.kind === 'server' && previews && IMAGE_EXT.test(media.filename)
  const filename = useMask(useOwn(by), true)
  const src = useMediaSrc(media.id, server ?? undefined, image)
  if (image && src)
    return (
      <img
        src={src}
        alt={filename(media.filename)}
        loading="lazy"
        className="max-h-28 max-w-full rounded-lg"
      />
    )
  return (
    <Surface
      as="span"
      row
      pad="sm"
      inset="chip"
      gap="xs"
      tone="highest"
      radius="md"
      fit
      text="xs"
      ink="muted"
    >
      <FileText size={12} className="shrink-0 text-primary" />
      <span className="truncate">
        <Masked text={media.filename} file by={by} />
      </span>
    </Surface>
  )
}

function PinEntry({
  pinned,
  server,
  canUnpin,
  onJump,
  onUnpin,
  profiles,
}: {
  pinned: Pinned
  server: string | null
  canUnpin: boolean
  onJump: (key: string) => void
  onUnpin: (key: string) => void
  profiles: boolean
}) {
  const { key, message: m } = pinned
  const { access, target } = useForwardAccess(m, { server: server ?? undefined })
  const text = { ...m, media: null, embeds: [] }
  const onClick = (e: MouseEvent) => {
    const hit = e.target instanceof Element ? e.target.closest('a, button, [role="button"]') : null
    if (hit && hit !== e.currentTarget) return
    onJump(key)
  }
  return (
    <Surface
      onClick={onClick}
      as="li"
      pad="md"
      inset="bar"
      gap="2xs"
      tone="base"
      radius="lg"
      border
      look="cursor-pointer hover:bg-surface-container-highest"
      place="group/pin"
    >
      <Row gap="sm" lineGap="2xs" wrap>
        <Row gap="sm" lineGap="none" wrap place="grow basis-32">
          <Row gap="sm" place="max-w-full">
            <ShownAvatar user={m.author} server={server} size={24} />
            {profiles ? (
              <ProfileButton user={m.author} server={server}>
                <ShownName
                  user={m.author}
                  server={server}
                  link
                  place="min-w-0"
                  look="truncate text-sm font-medium text-on-surface"
                />
              </ProfileButton>
            ) : (
              <ShownName
                user={m.author}
                server={server}
                place="min-w-0"
                look="truncate text-sm font-medium text-on-surface"
              />
            )}
          </Row>
          <MessageTime
            ts={m.created_at}
            className="max-w-full text-xs wrap-anywhere text-on-surface-variant"
          />
        </Row>
        <Row gap="2xs" place="ml-auto shrink-0">
          <Button
            variant="tonal"
            icon={CornerDownRight}
            onClick={() => onJump(key)}
            place="opacity-0 group-focus-within/pin:opacity-100 group-hover/pin:opacity-100 focus-visible:opacity-100 pointer-coarse:opacity-100"
          >
            Jump
          </Button>
          {canUnpin && (
            <IconButton
              icon={PinOff}
              label="Unpin Message"
              tone="danger"
              size="sm"
              onClick={() => onUnpin(key)}
            />
          )}
        </Row>
      </Row>
      {m.forward && <p className="text-xs text-on-surface-variant italic">Forwarded</p>}
      {(m.kind === 'poll' || m.poll?.snapshot) && (
        <Row as="p" gap="2xs" text="xs" ink="primary" look="font-medium">
          <ChartColumn size={12} />
          Poll
        </Row>
      )}
      {access === 'open' ? (
        <>
          <div className="max-h-36 overflow-hidden">
            <MarkdownMessage message={text} />
          </div>
          <PinMedia m={m} server={server} />
        </>
      ) : (
        <Row as="p" gap="2xs" wrap text="sm" ink="muted" place="min-w-0">
          <span className="italic">Forwarded message</span>
          {target && <RevealChannelPreview target={target} />}
        </Row>
      )}
    </Surface>
  )
}

function PinsList({ pins, canUnpin }: { pins: Pins; canUnpin: boolean }) {
  const state = useLive(pins.state)
  if (!state.open) return null
  return <PinsPanel pins={pins} state={state} canUnpin={canUnpin} />
}

// The pinned messages of the conversation on screen in the place around it, while they are
// open.
export function PinsWindow() {
  const here = useFeature(pinsFeature)
  const { mayPin } = useRowFlags(useRows('main'))
  return isUnsupported(here) ? null : <PinsList pins={here} canUnpin={mayPin} />
}

// A list that drops down from a conversation's header button (`button`, a selector of it), as a
// popover, or a sheet on phones: its title row (with a close button, on a sheet too with
// `sheetClose`), then `children`.
export function HeaderPopover({
  icon: Icon,
  title,
  button,
  sheetClose = false,
  onClose,
  children,
}: {
  icon: LucideIcon
  title: string
  button: string
  sheetClose?: boolean
  onClose: () => void
  children: ReactNode
}) {
  const titleId = useId()
  const corner = useRef<HTMLSpanElement>(null)
  return (
    <>
      <PaneCorner ref={corner} />
      <Anchored
        anchor={{ el: corner, align: 'end' }}
        toggle={button}
        height="list"
        labelledBy={titleId}
        onClose={onClose}
      >
        {sheet => (
          <>
            <Inset row pad="lg" inset="bar" gap="sm" place="shrink-0">
              <Icon size={18} className="text-on-surface-variant" />
              <h2 id={titleId} className="flex-1 text-base font-medium text-on-surface">
                {title}
              </h2>
              {(!sheet || sheetClose) && <CloseButton onClick={onClose} />}
            </Inset>
            {children}
          </>
        )}
      </Anchored>
    </>
  )
}

// The pinned messages of one conversation, as a popover (a sheet on phones).
function PinsPanel({ pins, state, canUnpin }: { pins: Pins; state: PinsState; canUnpin: boolean }) {
  const { place } = state
  const load = useLoad(
    useMemo(
      () =>
        fromLive<PinsState, Pinned[]>(
          time(),
          pins.state,
          (s, make) => {
            if (s.list === null)
              return s.failed ? make.failed('Try again in a moment.') : make.loading()
            return s.list.length ? make.ready(s.list) : make.empty()
          },
          pins.open
        ),
      [pins]
    )
  )
  return (
    <HeaderPopover icon={Pin} title={PINS_TITLE} button="[data-pins-button]" onClose={pins.close}>
      <Surface
        tone="plain"
        radius="none"
        border="top"
        pad="md"
        place="min-h-0 flex-auto overflow-y-auto overscroll-contain"
      >
        <Loaded
          load={load}
          what="pinned messages"
          empty={
            <EmptyState contained icon={Pin}>
              {`This ${place} doesn't have any pinned messages yet.`}
            </EmptyState>
          }
        >
          {list => (
            <Stack as="ul" gap="sm" aria-label={`Pinned messages in this ${place}`}>
              {list.map(pinned => (
                <PinEntry
                  key={pinned.key}
                  pinned={pinned}
                  server={state.server}
                  canUnpin={canUnpin}
                  onJump={pins.jump}
                  onUnpin={pins.unpin}
                  profiles={state.profiles}
                />
              ))}
            </Stack>
          )}
        </Loaded>
      </Surface>
    </HeaderPopover>
  )
}
