'use client'

import { longPress } from './context_menu'
import { look as moves } from '../lib/motion/play'
import { PrivateMark } from './channel_marks'
import { AnnouncementIcon } from './channel_topic'
import { VoiceRow } from './voice_row'
import { ChevronDown, FolderPlus, Hash, MessagesSquare, Plus, Volume2 } from 'lucide-react'
import {
  showChannelUnread,
  unfolded,
  unfoldedRows,
  type CategoryEntry,
  type ChannelDraft,
  type ChannelEntry,
  type Channels,
  type ChannelsState,
  type EndingsState,
  type ListEntry,
} from '../lib/place/channels'
import { CategoryLine, ChannelSeparatorRow } from './channel_separator'
import { categoryStyleOf, CATEGORIES_ZONE, NO_CATEGORY, fullIndex, zoneOf } from '../lib/categories'
import { IconButton, SideRow, CheckRow } from './controls'
import { OverflowTip, Tooltip } from './tooltip'
import { channelHint } from './channel_hint'
import { Covered } from './covered'
import { useNameLabels } from './name'
import { dragScope, useDrag, type DragSpec } from './drag'
import { NavigationList, Row, Stack, Surface } from './layout'
import { Masked, renameFieldCls } from './ui'
import { enterKey } from '../lib/keys'
import { useFeature, useLive } from '../lib/place/react'
import { constant } from '../lib/place/live'
import { isUnsupported } from '../lib/place/feature'
import { onboarding } from '../lib/place/onboarding'
import { curated, type GuideState } from '../lib/server_onboarding'
import { useDrawerClose } from './drawer'
import { useDisplay } from '../lib/display_store'
import { MutedIcon } from './notify_menu'
import { PingBadge } from './ping_badge'
import { UnreadEdges } from './unread_edges'
import { unreadTarget } from '../lib/unread_edges'
import { useLoaded, useServerLooks } from '../lib/place/use_looks'
import { ChannelRowEnd } from './typing_indicator'
import type { ChannelTyping } from '../lib/display'
import { labelWith } from '../lib/names'
import type { ShownPerson } from '../lib/people'
import { VoiceAvatars } from './voice_avatars'

// The people in the hidden voice channels, and the pings, typing or unread dot for hidden text channels.
function FoldedEnd({
  ends,
  hidden,
  mode,
}: {
  ends: EndingsState
  hidden: ChannelEntry[]
  mode: ChannelTyping
}) {
  const found = hidden.flatMap(c => ends.of.get(c.key) ?? [])
  const pings = found.reduce((n, e) => n + e.pings, 0)
  const typers = new Map(found.flatMap(e => e.typers.map(t => [t.who, t] as const)))
  const status =
    pings > 0 ? (
      <PingBadge count={pings} className="ml-auto tracking-normal" />
    ) : (
      <ChannelRowEnd
        typers={[...typers.values()]}
        pings={0}
        unread={found.some(e => showChannelUnread(e, false))}
        peer={ends.server === null}
        mode={mode}
      />
    )
  const unique = new Map<string, ShownPerson>()
  for (const channel of hidden) {
    for (const person of ends.voices.get(channel.key) ?? []) unique.set(person.username, person)
  }
  if (!unique.size) return status
  return (
    <Row as="span" gap="xs" place="ml-auto shrink-0">
      <VoiceAvatars people={[...unique.values()]} peer={ends.server === null} />
      {status}
    </Row>
  )
}

function NameField({
  channels,
  draft,
  blurSubmits,
}: {
  channels: Channels
  draft: ChannelDraft
  blurSubmits: boolean
}) {
  return (
    <input
      autoFocus
      value={draft.name}
      maxLength={draft.max ?? undefined}
      onChange={e => channels.nameDraft(e.target.value)}
      onKeyDown={e => {
        if (enterKey(e)) channels.submitDraft()
        if (e.key === 'Escape') channels.dropDraft()
      }}
      onBlur={blurSubmits ? channels.submitDraft : undefined}
      placeholder="channel name"
      aria-label={draft.mode === 'create' ? 'New channel name' : 'Channel name'}
      className={`${renameFieldCls} min-w-0 grow basis-20`}
    />
  )
}

// The field in a channel's place while it is renamed.
function RenameField({ channels, draft }: { channels: Channels; draft: ChannelDraft }) {
  return (
    <Surface as="span" pad="sm" inset="bar" tone="plain" radius="none">
      <Row as="span" gap="none">
        <NameField channels={channels} draft={draft} blurSubmits />
      </Row>
    </Surface>
  )
}

// The field that names a new channel, with its kind and what it takes.
function CreateField({
  channels,
  draft,
}: {
  channels: Channels
  draft: ChannelDraft & { mode: 'create' }
}) {
  const kind = (k: 'text' | 'voice' | 'forum') => (
    <IconButton
      icon={k === 'text' ? Hash : k === 'forum' ? MessagesSquare : Volume2}
      label={k === 'text' ? 'Text channel' : k === 'forum' ? 'Forum' : 'Voice channel'}
      size="sm"
      shape="square"
      pressed={draft.kind === k}
      onMouseDown={e => e.preventDefault()}
      onClick={() => channels.setDraftKind(k)}
    />
  )
  return (
    <Surface
      as="span"
      pad="sm"
      gap="2xs"
      tone="plain"
      radius="none"
      onBlur={e => {
        if (!e.currentTarget.contains(e.relatedTarget)) channels.submitDraft()
      }}
    >
      <Row as="span" gap="xs" wrap>
        <Row as="span" gap="3xs" wrap place="max-w-full">
          {kind('text')}
          {kind('voice')}
          {draft.forums && kind('forum')}
        </Row>
        <NameField channels={channels} draft={draft} blurSubmits={false} />
      </Row>
      {draft.kind === 'text' && draft.textOnly !== null && (
        <CheckRow
          onMouseDown={e => e.preventDefault()}
          checked={draft.textOnly}
          onChange={on => channels.setDraftTextOnly(on)}
          label="Text only"
        />
      )}
    </Surface>
  )
}

// The channels of a server or a room in their categories, whichever place they are in, with the
// fields that add or rename a channel.
export function ChannelList({
  channels,
  state: complete,
  rowProps,
  categoryProps,
}: {
  channels: Channels
  state: ChannelsState
  rowProps?: (channel: ChannelEntry) => Record<`data-${string}`, string>
  categoryProps?: (category: CategoryEntry) => Record<`data-${string}`, string>
}) {
  const say = useNameLabels()
  const ends = useLive(channels.ends)
  const joining = useFeature(onboarding)
  const at = isUnsupported(joining) ? null : joining
  const guide = useLive(at?.guide.data ?? constant<GuideState | null>(null))
  const thread = useLive(at?.threadChannel ?? constant<string | null>(null))
  const progress = guide?.me.state === 'in' ? guide.progress : undefined
  const state = curated(complete, ends, progress, thread)
  const closeDrawer = useDrawerClose()
  const mutedUnread = useDisplay(s => s.display.mutedUnread)
  const channelTyping = useDisplay(s => s.display.channelTyping)
  useLoaded(useServerLooks(ends.server), ends.ask)
  const moving = useDrag(s => s.group === 'channel')
  const over = useDrag(s => s.zone)
  const rowKey = (r: ListEntry) =>
    r.kind === 'channel' ? `ch:${r.channel.key}` : `sep:${r.separator.key}`
  const rowDrag = (kind: 'channel' | 'separator', key: string): DragSpec | undefined => {
    if (!state.canManage) return
    const dragKey = (kind === 'channel' ? 'ch:' : 'sep:') + key
    return {
      group: 'channel',
      key: dragKey,
      zones: zone => zone === NO_CATEGORY || state.categories.some(c => zoneOf(c.key) === zone),
      onDrop: ({ zone, index }) => {
        const now = channels.state.get()
        if (!now.canManage) return
        const dest = now.categories.find(c => zoneOf(c.key) === zone)
        if (!dest && zone !== NO_CATEGORY) return
        const full = dest?.rows ?? now.loose
        const onScreen = curated(now, channels.ends.get(), progress, thread)
        const visible = onScreen.categories.find(c => zoneOf(c.key) === zone)
        const shown = visible ? unfoldedRows(visible) : onScreen.loose
        channels.move({
          kind,
          key,
          category: dest?.key ?? null,
          index: fullIndex(full.map(rowKey), shown.map(rowKey), dragKey, index),
        })
      },
    }
  }
  const categoryDrag = (key: string): DragSpec | undefined =>
    state.canManage
      ? {
          group: 'category',
          key: 'cat:' + key,
          zones: zone => zone === CATEGORIES_ZONE,
          onDrop: ({ index }) => {
            const now = channels.state.get()
            if (now.canManage)
              channels.move({
                kind: 'category',
                key,
                index: fullIndex(
                  now.categories.map(c => c.key),
                  state.categories.map(c => c.key),
                  key,
                  index
                ),
              })
          },
        }
      : undefined
  const textRow = (c: ChannelEntry) => {
    const end = ends.of.get(c.key)
    const muted = end?.muted ?? false
    const bold = end?.bold ?? false
    const header = channelHint(c.name, state.ownPlace, say.hiding, c.topic)
    return (
      <Tooltip
        key={c.key}
        content={header}
        side={c.topic ? 'right' : undefined}
        overflow={!c.topic?.trim()}
      >
        <SideRow
          {...rowProps?.(c)}
          data-unread-target={end && unreadTarget(end.unread, !!end.mentioned, end.muted)}
          onClick={() => channels.open(c.key)}
          {...longPress(
            (x, y) => channels.channelMenu(c.key, x, y, { header }),
            rowDrag('channel', c.key)
          )}
          tone={bold ? 'strong' : 'plain'}
          current={c.active}
          dim={muted}
        >
          {c.forum ? (
            <MessagesSquare size={16} className="shrink-0" aria-label="Forum" />
          ) : c.announcement ? (
            <AnnouncementIcon size={16} className="inline-flex shrink-0" />
          ) : (
            <Hash size={16} className="shrink-0" />
          )}
          <Covered what="channel" data-tip-text="" look="truncate">
            <Masked text={c.name} own={state.ownPlace} />
          </Covered>
          {c.private && <PrivateMark size={12} />}
          {end && (
            <>
              <MutedIcon scope={end.scope} />
              <ChannelRowEnd
                mode={channelTyping}
                peer={ends.server === null}
                typers={end.typers}
                pings={end.pings}
                unread={showChannelUnread(end, mutedUnread)}
              />
            </>
          )}
        </SideRow>
      </Tooltip>
    )
  }
  const draft = useLive(channels.draft)
  const row = (c: ChannelEntry) =>
    draft?.mode === 'rename' && draft.key === c.key ? (
      <RenameField key={c.key} channels={channels} draft={draft} />
    ) : c.kind === 'voice' ? (
      <VoiceRow
        key={c.key}
        channel={c}
        own={state.ownPlace}
        menu={(x, y, options) => channels.channelMenu(c.key, x, y, options)}
        drag={rowDrag('channel', c.key)}
      />
    ) : (
      textRow(c)
    )
  const createRow = (category: string | null) =>
    draft?.mode === 'create' && draft.category === category ? (
      <CreateField channels={channels} draft={draft} />
    ) : null
  const listRow = (r: ListEntry) =>
    r.kind === 'channel' ? (
      row(r.channel)
    ) : (
      <ChannelSeparatorRow
        key={`sep:${r.separator.key}`}
        label={r.separator.label}
        style={r.separator.style}
        own={state.ownPlace}
        menu={(x, y) => channels.separatorMenu(r.separator.key, x, y)}
        drag={rowDrag('separator', r.separator.key)}
      />
    )
  const zoneLook = (zone: string | undefined, empty: boolean) =>
    `rounded-lg transition-colors ${
      moving && empty
        ? 'min-h-8 w-side-row self-center border-2 border-dashed border-outline-variant'
        : ''
    } ${moving && zone !== undefined && over === zone ? 'bg-primary-container/40' : ''}` as const

  const categoryBlock = (category: CategoryEntry) => {
    const visible = unfoldedRows(category)
    const kept = unfolded(category)
    const hidden = category.open ? [] : category.channels.filter(c => !kept.includes(c))
    const hiddenEnds = hidden.map(c => ends.of.get(c.key)).filter(e => e && !e.muted)
    const zone = zoneOf(category.key)
    const header = channelHint(category.name, state.ownPlace, say.hiding)
    return (
      <Surface
        key={category.key}
        data-drag-box
        pad="none"
        tone="plain"
        radius="md"
        place="group/cat"
      >
        <Surface pad="sm" inset="line" tone="plain" radius="none">
          <Row gap="2xs" wrap justify="end">
            <Row gap="none" place={hiddenEnds.some(e => e?.pings) ? 'grow basis-20' : 'flex-1'}>
              <OverflowTip content={header}>
                <SideRow
                  {...categoryProps?.(category)}
                  data-unread-target={unreadTarget(
                    hiddenEnds.some(e => e?.unread),
                    hiddenEnds.some(e => e?.mentioned)
                  )}
                  onClick={() => channels.setOpen(category.key, !category.open)}
                  {...longPress(
                    (x, y) => channels.categoryMenu(category.key, x, y, { header }),
                    categoryDrag(category.key)
                  )}
                  tone="heading"
                  open={category.open}
                  caps={categoryStyleOf(category.style) === 'default'}
                >
                  <ChevronDown
                    size={14}
                    {...moves('expand')}
                    className={`vt-fold shrink-0 ${category.open ? '' : 'vt-shut -rotate-90'}`}
                  />
                  <Covered what="channel" data-tip-text="" look="truncate">
                    <Masked text={category.name} own={state.ownPlace} />
                  </Covered>
                  <CategoryLine style={category.style} />
                  {hidden.length > 0 && (
                    <FoldedEnd ends={ends} hidden={hidden} mode={channelTyping} />
                  )}
                </SideRow>
              </OverflowTip>
            </Row>
            {state.canManage && (
              <IconButton
                icon={Plus}
                label={say.line(
                  'Create channel',
                  () =>
                    labelWith`Create channel in ${say.covered(category.name, 'category', state.ownPlace)}`
                )}
                tooltip="Create channel"
                size="sm"
                onClick={() => channels.startCreate(category.key)}
                place="md:opacity-0 md:group-hover/cat:opacity-100 md:focus-visible:opacity-100 pointer-coarse:opacity-100"
              />
            )}
          </Row>
        </Surface>
        <NavigationList
          data-drop-zone={zone}
          data-drop-label={zone === undefined ? undefined : category.name}
          look={zoneLook(zone, visible.length === 0)}
        >
          {visible.map(listRow)}
          {createRow(category.key)}
        </NavigationList>
      </Surface>
    )
  }

  const loose = NO_CATEGORY
  return (
    <>
      <Surface pad="md" inset="sides" tone="plain" radius="none" look="@container">
        <Row gap="xs" wrap justify="between">
          <span className="max-w-full truncate text-xs font-medium text-on-surface-variant @min-[6rem]:tracking-wider @min-[6rem]:uppercase">
            Channels
          </span>
          {state.canManage && (
            <Row as="span" gap="3xs" place="ml-auto">
              <IconButton
                icon={FolderPlus}
                label="Create category"
                size="sm"
                onClick={e => channels.addCategory(e.clientX, e.clientY)}
              />
              <IconButton
                icon={Plus}
                label="Create channel"
                size="sm"
                onClick={() => channels.startCreate(null)}
              />
            </Row>
          )}
        </Row>
      </Surface>
      <UnreadEdges fill>
        <div ref={dragScope} className="min-h-0 flex-1 overflow-y-auto">
          <Stack gap="2xs">
            {at && progress && (
              <SideRow
                tone="primary"
                onClick={() => {
                  closeDrawer()
                  at.guide.open('browse')
                }}
              >
                <span className="min-w-0 wrap-anywhere">Browse channels</span>
              </SideRow>
            )}
            <NavigationList
              data-drop-zone={loose}
              data-drop-label={loose === undefined ? undefined : 'No category'}
              look={zoneLook(loose, state.loose.length === 0 && state.categories.length > 0)}
            >
              {state.loose.map(listRow)}
              {createRow(null)}
            </NavigationList>
            {state.categories.length > 0 && (
              <Stack data-drop-zone={CATEGORIES_ZONE} gap="2xs">
                {state.categories.map(categoryBlock)}
              </Stack>
            )}
            {state.empty !== null && (
              <Surface pad="lg" inset="bar" tone="plain" radius="none">
                <p className="text-sm text-on-surface-variant">{state.empty}</p>
              </Surface>
            )}
          </Stack>
        </div>
      </UnreadEdges>
    </>
  )
}
