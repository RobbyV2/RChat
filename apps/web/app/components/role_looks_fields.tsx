'use client'
import { useRef, useState } from 'react'
import { SmilePlus, X } from 'lucide-react'
import { IconButton, CheckRow } from './controls'
import { EmojiPicker } from './emoji_picker'
import { Grid, Row } from './layout'
import { useNameLabels } from './name'
import { notAName, labelWith } from '../lib/names'

export interface RoleLooksPatch {
  icon?: string | null
  hoist?: boolean
  tint?: boolean
}

// How a role shows, on hosted servers and P2P rooms alike: its icon (one emoji after its members'
// names), whether its members show in a group of their own, and whether it colors their names.
export function RoleLooksFields({
  name,
  icon,
  hoist,
  tint,
  locked,
  onChange,
}: {
  name: string
  icon: string | null
  hoist: boolean
  tint: boolean
  locked: string | null
  onChange: (patch: RoleLooksPatch) => void
}) {
  const [picking, setPicking] = useState(false)
  const ref = useRef<HTMLButtonElement>(null)
  const say = useNameLabels()
  const called = say.covered(name, 'this role', true)
  const iconTitle = locked
    ? notAName(locked)
    : icon
      ? labelWith`Change the icon of ${called}`
      : labelWith`Add an icon to ${called}`
  const check = (checked: boolean, text: string, hint: string, flip: () => void) => (
    <CheckRow
      title={locked ?? hint}
      checked={checked}
      disabled={!!locked}
      onChange={flip}
      label={text}
    />
  )
  return (
    <Row data-role-looks gap="sm" wrap lineGap="2xs">
      <Row as="span" gap="2xs">
        <IconButton
          ref={ref}
          {...(icon ? { glyph: icon } : { icon: SmilePlus })}
          label={iconTitle}
          tone="tonal"
          shape="square"
          aria-expanded={picking}
          disabled={!!locked}
          onClick={() => setPicking(p => !p)}
        />
        {icon && !locked && (
          <IconButton
            icon={X}
            label={labelWith`Remove the icon of ${called}`}
            tone="tonal"
            shape="square"
            onClick={() => onChange({ icon: null })}
          />
        )}
      </Row>
      <Grid cols="cards" gap="none" place="grow basis-56">
        {check(
          hoist,
          'Show members separately',
          'Its members get a group of their own in the member list',
          () => onChange({ hoist: !hoist })
        )}
        {check(tint, 'Color member names', "Its color shows on its members' names", () =>
          onChange({ tint: !tint })
        )}
      </Grid>
      {picking && (
        <EmojiPicker
          anchor={ref.current}
          side="bottom"
          align="start"
          label="Role icon"
          onPick={emoji => {
            setPicking(false)
            onChange({ icon: emoji })
          }}
          onClose={() => setPicking(false)}
        />
      )}
    </Row>
  )
}
