'use client'

import { AboutIcon } from './about_icon'
import { CardButton, IconButton } from './controls'
import { Name } from './name'
import type { CSSProperties } from 'react'
import { ChevronDown, Settings, UserPlus } from 'lucide-react'
import { GEAR_CHIP_CSS, headerColors } from '../lib/server_colors'
import { longPress } from './context_menu'
import { Inset, Row } from './layout'
import { StoredLock } from './storage_settings'
import { P2pBadge } from './p2p/p2p_badge'
import { ServerBirthday } from './fx/fun_moments'
import type { Channels, PlaceHead } from '../lib/place/channels'
import { useLive } from '../lib/place/react'

const gearCls =
  'flex h-8 w-8 shrink-0 items-center justify-center rounded-full outline-offset-2 focus-visible:outline-2'

// The header of a server's sidebar, whichever place the server is: its name (which opens the
// server's menu), what it is, and the ways into its invites and settings. `preview` draws it
// as a picture of itself, with nothing to press.
export function ServerHeader({
  head,
  onSettings,
  onInvite,
  onMenu,
  preview = false,
}: {
  head: PlaceHead
  onSettings?: () => void
  onInvite?: () => void
  // Opens the server's menu at a point: a click, a right-click or a long press on the name.
  onMenu?: (x: number, y: number) => void
  preview?: boolean
}) {
  const colors = headerColors(head.banner, head.nameColor)
  const style: CSSProperties | undefined = colors?.bg
    ? ({
        background: colors.bg,
        borderColor: `color-mix(in srgb, ${colors.bg} 78%, ${colors.gear})`,
        '--hdr-gear': colors.gear,
      } as CSSProperties)
    : undefined
  // On a banner the controls sit on a chip of the theme's surface so they read on any color.
  const chip = colors?.bg ? ({ '--gear-chip': GEAR_CHIP_CSS } as CSSProperties) : undefined
  const gear = chip
    ? `${gearCls} bg-gear-chip text-on-surface shadow-elevation-1 hover:bg-surface-container-highest focus-visible:outline-hdr-gear`
    : `${gearCls} text-on-surface-variant hover:bg-surface-container-high hover:text-on-surface focus-visible:outline-primary`
  // The server can choose a name color. The lock, P2P mark and menu affordance
  // still need the automatically contrasted ink, independent of that choice.
  const ink = colors?.gear
    ? ({
        '--color-on-surface-variant': colors.gear,
        '--color-tertiary': colors.gear,
        '--color-primary': colors.gear,
        '--color-on-surface': colors.gear,
      } as CSSProperties)
    : undefined
  const menu = !preview && onMenu
  const named = (
    <Inset as="span" pad="lg" inset="line" gap="3xs" place="w-full" justify="center">
      <Row as="span" gap="2xs" place="w-full">
        {head.glyph && !head.logo && (
          <span
            aria-hidden
            className="relative flex aspect-square w-8 max-w-1/4 shrink-0 items-center justify-center overflow-hidden rounded-lg"
          >
            <AboutIcon glyph={head.glyph} />
          </span>
        )}
        <Row as="span" gap="2xs" wrap place="flex-1">
          {head.logo ? (
            <img src="/rchat_logo.png" alt="RChat" className="h-8 w-auto min-w-0 object-contain" />
          ) : (
            <Name
              data-server-name
              of={head.name}
              fit={!preview}
              color={colors?.fg || undefined}
              place="min-w-0 grow basis-12"
              look="truncate font-semibold"
            />
          )}
          {head.stored && !preview && <StoredLock />}
          {head.createdAt !== null && !preview && <ServerBirthday createdAt={head.createdAt} />}
        </Row>
        {menu && (
          <ChevronDown
            size={14}
            aria-hidden
            className="shrink-0 text-on-surface-variant group-hover:text-primary group-focus-visible:text-primary"
          />
        )}
      </Row>
      {(head.peer || head.line !== null) && (
        <Row as="span" gap="xs" text="xs" ink="muted" wrap>
          {head.peer && <P2pBadge />}
          {head.line !== null && (
            <span data-server-line className="min-w-0 truncate tabular-nums">
              {head.line}
            </span>
          )}
        </Row>
      )}
    </Inset>
  )
  return (
    <header style={style} className="shrink-0">
      <Inset pad="none" border="bottom" look="min-h-12 **:focus-visible:-outline-offset-2">
        <Row gap="none" align="stretch" wrap place="grow">
          <h2 style={ink} className="flex min-w-0 grow basis-28">
            {menu ? (
              <CardButton
                {...longPress(menu)}
                aria-haspopup="menu"
                title={head.peer ? 'Room menu' : 'Server menu'}
                onClick={e => {
                  const r = e.currentTarget.getBoundingClientRect()
                  menu(r.left + 12, r.bottom)
                }}
                onKeyDown={e => {
                  if (
                    e.key !== 'ArrowDown' ||
                    e.defaultPrevented ||
                    e.altKey ||
                    e.ctrlKey ||
                    e.metaKey ||
                    e.shiftKey
                  )
                    return
                  e.preventDefault()
                  e.currentTarget.click()
                }}
                place="group w-full"
                pad="flush"
              >
                {named}
              </CardButton>
            ) : (
              named
            )}
          </h2>
          {preview
            ? head.canSet && (
                <Inset as="span" row pad="sm" inset="sides" place="ml-auto">
                  <span aria-hidden style={chip} className={gear}>
                    <Settings size={18} />
                  </span>
                </Inset>
              )
            : (onInvite || onSettings) && (
                <span style={chip} className="ml-auto flex shrink-0">
                  <Inset as="span" row pad="sm" inset="sides" gap="3xs">
                    {onInvite && (
                      <IconButton
                        icon={UserPlus}
                        label="Invite people"
                        tone={chip ? 'banner' : 'plain'}
                        onClick={onInvite}
                      />
                    )}
                    {onSettings && (
                      <IconButton
                        icon={Settings}
                        label="Server settings"
                        tone={chip ? 'banner' : 'plain'}
                        onClick={onSettings}
                      />
                    )}
                  </Inset>
                </span>
              )}
        </Row>
      </Inset>
    </header>
  )
}

// The header of the server whose channels `channels` lists.
export function PlaceHeader({ channels }: { channels: Channels }) {
  const head = useLive(channels.head)
  if (!head) return null
  return (
    <ServerHeader
      head={head}
      onMenu={channels.headMenu}
      onInvite={head.canInvite ? channels.invite : undefined}
      onSettings={head.canSet ? channels.openSettings : undefined}
    />
  )
}
