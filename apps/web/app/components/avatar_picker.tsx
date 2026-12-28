'use client'

import { pictured } from '../lib/people'
import { IDENTICON_DEFAULT_BG, IDENTICON_PRESETS } from '../lib/identicon'
import { useStore } from '../lib/store'
import type { ReactNode } from 'react'
import type { AvatarKind } from '../lib/types'
import { ColorField } from './color_field'
import { ActionGrid, Row, Stack } from './layout'
import { UserAvatar } from './user_avatar'
import { CardButton, ColorInput } from './controls'
import { notAName } from '../lib/names'

interface Props {
  username: string
  kind: AvatarKind
  color: string
  onKind: (kind: AvatarKind) => void
  onColor: (color: string) => void
  background?: string | null
  onBackground?: (color: string | null) => void
  // Draws a choice in place of the account avatar (a P2P identity's picture comes from its key).
  avatar?: (kind: AvatarKind, color: string | null) => ReactNode
  disabled?: boolean
}

export function AvatarPicker({
  username,
  kind,
  color,
  onKind,
  onColor,
  background = null,
  onBackground,
  avatar,
  disabled = false,
}: Props) {
  const theme = useStore(s => s.theme)
  const option = (value: AvatarKind, label: string) => (
    <CardButton
      title={notAName(`${label} avatar`)}
      disabled={disabled}
      onClick={() => onKind(value)}
      tone="outlined"
      column
      pad="md"
      pressed={kind === value}
    >
      {avatar ? (
        avatar(value, value === 'color' ? color : background)
      ) : (
        <UserAvatar
          person={pictured(
            username.trim().toLowerCase() || 'preview',
            { kind: value, color: value === 'color' ? color : background },
            'editor'
          )}
          size={48}
        />
      )}
      <span className="max-w-full text-xs wrap-anywhere text-on-surface-variant">{label}</span>
    </CardButton>
  )
  return (
    <Stack gap="sm">
      <span className="text-sm text-on-surface-variant">Avatar</span>
      <ActionGrid label="Avatar">
        {option('identicon', 'Identicon')}
        {option('color', 'Color')}
      </ActionGrid>
      {kind === 'color' && (
        <Row as="label" gap="md" wrap>
          <span className="text-sm text-on-surface-variant">Background color</span>
          <ColorInput named="outside" value={color} disabled={disabled} onChange={onColor} />
        </Row>
      )}
      {kind === 'identicon' && onBackground && (
        <Stack gap="xs">
          <span className="text-sm text-on-surface-variant">Identicon background</span>
          <ColorField
            label="Identicon background"
            value={background}
            shown={background ?? IDENTICON_DEFAULT_BG[theme]}
            onChange={onBackground}
            presets={IDENTICON_PRESETS}
            defaultNote="Default"
            resetLabel="Use default"
          />
        </Stack>
      )}
    </Stack>
  )
}
