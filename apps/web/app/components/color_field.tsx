'use client'

import { useState } from 'react'
import { validColor } from '../lib/profile'
import { onColor } from '../lib/server_colors'
import { Button, ColorInput, Swatch, TextField } from './controls'
import { Row, Stack } from './layout'
import { notAName } from '../lib/names'

interface ColorPreset {
  color: string
  label: string
}

export function ColorField({
  label,
  value,
  shown,
  onChange,
  presets = [],
  defaultNote,
  resetLabel,
}: {
  label: string
  value: string | null
  shown: string
  onChange: (color: string | null) => void
  presets?: ColorPreset[]
  defaultNote: string
  resetLabel: string
}) {
  const [text, setText] = useState(value ?? '')
  const [seen, setSeen] = useState(value)
  if (seen !== value) {
    setSeen(value)
    setText(value ?? '')
  }
  const current = value?.toLowerCase() ?? null
  return (
    <Stack role="group" aria-label={label} gap="sm">
      {presets.length > 0 && (
        <Row gap="sm" wrap>
          {presets.map(p => {
            const on = current === p.color
            return (
              <Swatch
                key={p.color}
                color={p.color}
                ink={onColor(p.color)}
                on={on}
                label={notAName(`${label}: ${p.label}`)}
                tooltip={notAName(p.label)}
                onClick={() => onChange(p.color)}
              />
            )
          })}
        </Row>
      )}
      <Row gap="md" wrap>
        <ColorInput
          value={shown}
          title="Pick a custom color"
          label={notAName(`${label}: custom color`)}
          onChange={onChange}
        />
        <TextField
          width={24}
          label={notAName(`${label} hex code`)}
          labelShown={false}
          place="self-stretch"
          value={text}
          maxLength={7}
          spellCheck={false}
          autoComplete="off"
          placeholder={shown}
          onChange={e => {
            const next = e.target.value.trim()
            const hex = next.startsWith('#') ? next : `#${next}`
            setText(next)
            if (validColor(hex)) onChange(hex.toLowerCase())
          }}
          onBlur={() => setText(value ?? '')}
          size="sm"
          fill={false}
        />
        {value === null ? (
          <span className="text-xs text-on-surface-variant">{defaultNote}</span>
        ) : (
          <Button onClick={() => onChange(null)}>{resetLabel}</Button>
        )}
      </Row>
    </Stack>
  )
}
