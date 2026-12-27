'use client'

import type { CSSProperties, ReactNode } from 'react'
import { Folder as FolderIcon, FolderOpen, Mail, Waypoints } from 'lucide-react'
import type { DropTarget } from '../lib/drag'
import {
  labelList,
  labelWith,
  notAName,
  unnamed,
  type Label,
  type NameLabeller,
  type ServerName,
} from '../lib/names'
import type { Folder } from '../lib/nav_layout'
import type { NotifyScope } from '../lib/notify'
import { unreadTarget } from '../lib/unread_edges'
import { voiceLabel } from '../lib/voice_rail'
import type { longPress } from './context_menu'
import { Tile } from './controls'
import { Grid, Inset, Stack, Surface } from './layout'
import { MutedIcon } from './notify_menu'
import { RailPingBadge, pingLabel } from './ping_badge'
import { RailVoiceBadge } from './rail_voice_badge'

type Press = ReturnType<typeof longPress>
type Data = Record<`data-${string}`, string | undefined>

const strip = (key: string | null, prefix: string) =>
  key?.startsWith(prefix) ? key.slice(prefix.length) : null

// Where a dragged server tile lands on its rail: onto a folder, onto another server (a new
// folder), into an open folder's list, or at a place of the rail.
export const dropOnRail = (
  { zone, index, onto }: DropTarget,
  keys: { folder: string; server: string; zone: string },
  rail: {
    addToFolder(folder: string): void
    merge(server: string): void
    moveIntoFolder(folder: string, index: number): void
    move(index: number): void
  }
) => {
  const folder = strip(onto, keys.folder)
  const target = strip(onto, keys.server)
  const into = strip(zone, keys.zone)
  if (folder !== null) rail.addToFolder(folder)
  else if (target !== null) rail.merge(target)
  else if (into !== null) rail.moveIntoFolder(into, index)
  else rail.move(index)
}

export function UnreadDot() {
  return (
    <span
      title="Unread messages"
      aria-hidden
      className="absolute -top-1 -right-1 h-3 w-3 rounded-full border-2 border-rail-cut bg-error"
    />
  )
}

export function LettersTile({
  active,
  unread,
  onClick,
}: {
  active: boolean
  unread: number
  onClick: () => void
}) {
  return (
    <Tile
      data-rail="letters"
      data-unread-target={unreadTarget(unread > 0, false)}
      aria-current={active ? 'page' : undefined}
      tone={active ? 'active' : 'idle'}
      label={unread ? labelWith`Letters, ${unread} unread` : 'Letters'}
      onClick={onClick}
    >
      <Mail size={22} aria-hidden />
      {unread > 0 && <RailPingBadge count={unread} />}
    </Tile>
  )
}

// What a folder is called: its own name, else its first servers.
export const folderLabel = (
  folder: Folder,
  names: readonly ServerName[],
  say: NameLabeller,
  lead: '' | 'P2P folder: ' = ''
): Label =>
  folder.name
    ? notAName(folder.name)
    : say.line('Folder', () => {
        const some = labelList(names.slice(0, 4).map(n => say(n)))
        const all = names.length > 4 ? labelWith`${some} and ${names.length - 4} more` : some
        return labelWith`${unnamed(lead)}${all}`
      })

// A server's tile on the rail, hosted or P2P: its picture, dimmed while muted, with the mute,
// creator, ping, unread and voice marks. A P2P server's ring is dashed and carries a badge: it
// lives on its members' devices.
export function RailTile({
  peer = false,
  active,
  called,
  creator = false,
  muted,
  unread,
  mentioned,
  pings,
  voice,
  scope,
  inFolder,
  press,
  onClick,
  data,
  children,
}: {
  peer?: boolean
  active: boolean
  called: Label
  creator?: boolean
  muted: boolean
  unread: boolean
  mentioned: boolean
  pings: number
  voice: number
  scope: NotifyScope
  inFolder: boolean
  press: Press
  onClick: () => void
  data?: Data
  children: ReactNode
}) {
  const tone = peer ? (active ? 'p2p-server-active' : 'p2p-server') : active ? 'active' : 'idle'
  const kind = unnamed(peer ? ', peer-to-peer' : '')
  return (
    <Tile
      {...data}
      data-unread-target={unreadTarget(unread, mentioned, muted)}
      aria-current={active ? 'page' : undefined}
      onClick={onClick}
      {...press}
      data-drop-onto={inFolder ? undefined : 'Create folder'}
      tone={tone}
      label={labelWith`${called}${kind}${unnamed(creator ? ' (Creator)' : '')}${unnamed(muted ? ', muted' : '')}${pings ? labelWith`, ${pingLabel(pings)}` : unnamed('')}${voiceLabel(voice)}`}
    >
      <span
        className={`flex h-full w-full items-center justify-center rounded-inherit ${muted && !active ? 'opacity-50' : ''}`}
      >
        {children}
      </span>
      {peer && (
        <span
          aria-hidden
          className="absolute -right-1 -bottom-1 flex size-4.5 items-center justify-center rounded-full border-2 border-rail-cut bg-tertiary text-on-tertiary"
        >
          <Waypoints size={9} strokeWidth={2.5} />
        </span>
      )}
      <MutedIcon
        scope={scope}
        size={10}
        className="absolute -bottom-1 -left-1 size-5 items-center justify-center rounded-full border-2 border-rail-cut bg-surface-container-highest text-on-surface-variant"
      />
      {creator && !peer && (
        <Surface
          title="Creator"
          as="span"
          pad="xs"
          inset="sides"
          tone="plain"
          radius="full"
          look="bg-tertiary-container text-3xs leading-4 font-bold text-on-tertiary-container"
          place="absolute -right-1 -bottom-0.5"
        >
          C
        </Surface>
      )}
      {pings > 0 ? <RailPingBadge count={pings} /> : unread && <UnreadDot />}
      <RailVoiceBadge count={voice} />
    </Tile>
  )
}

// A picture of a server in a closed folder's grid.
export function RailMini({ active = false, children }: { active?: boolean; children: ReactNode }) {
  return (
    <span
      className={`flex min-h-0 min-w-0 items-center justify-center overflow-hidden rounded-md text-3xs leading-none font-semibold ${
        active ? 'bg-primary text-on-primary' : 'folder-mini'
      }`}
    >
      {children}
    </span>
  )
}

// A folder of the rail, hosted or P2P: closed, a grid of its first four servers with the
// folder's marks; open, its header over its servers' tiles, which take drops (`zone`).
export function RailFolder({
  peer = false,
  folder,
  label,
  style,
  unread,
  mentioned,
  pings,
  voice,
  zone,
  press,
  onToggle,
  data,
  minis,
  children,
}: {
  peer?: boolean
  folder: Folder
  label: Label
  style: CSSProperties | undefined
  unread: boolean
  mentioned: boolean
  pings: number
  voice: number
  zone: string
  press: Press
  onToggle: () => void
  data?: Data
  // The pictures of its first four servers.
  minis: ReactNode
  children: ReactNode
}) {
  const header = {
    ...data,
    label: labelWith`${label}${voiceLabel(voice)}`,
    'data-unread-target': unreadTarget(unread, mentioned),
    'aria-expanded': folder.open,
    'data-drop-onto': 'Add to folder',
    onClick: onToggle,
    ...press,
  }
  if (!folder.open)
    return (
      <Tile {...header} tone={peer ? 'p2p-folder' : 'folder'} tint={style}>
        <Grid as="span" cols={2} gap="2xs" look="size-9 grid-rows-2">
          {minis}
        </Grid>
        <span
          aria-hidden
          className={`${peer ? 'folder-badge-p2p' : 'folder-badge'} absolute -right-1 -bottom-1 flex size-4.5 items-center justify-center rounded-full border-2 border-rail-cut`}
        >
          <FolderIcon size={9} strokeWidth={2.5} />
        </span>
        {pings > 0 ? <RailPingBadge count={pings} /> : unread && <UnreadDot />}
        <RailVoiceBadge count={voice} />
      </Tile>
    )
  return (
    <div data-drag-box style={style} className="folder-group w-14 shrink-0 rounded-group">
      <Inset pad="2xs" inset="bar" align="center">
        <Tile {...header} tone={peer ? 'p2p-folder-open' : 'folder-open'}>
          <FolderOpen size={22} />
        </Tile>
        <Stack data-drop-zone={zone} data-drop-label="Add to folder" gap="sm" align="center">
          {children}
        </Stack>
      </Inset>
    </div>
  )
}
