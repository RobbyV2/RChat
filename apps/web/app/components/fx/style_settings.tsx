'use client'

import { useId } from 'react'
import { notAName } from '../../lib/names'
import { Button, SwitchRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Choice, SettingNotes } from '../settings_fields'
import { FieldError } from '../ui'
import { useFx } from './fx_layer'
import '../../vintage.css'

const styles = [
  { value: 'standard', label: 'Standard' },
  { value: 'vintage', label: 'Vintage' },
] as const
const options = [
  ['aprilFools', 'April Fools’ vintage day', 'Use Vintage on April 1 when fun effects are on.'],
  ['dither', 'Dithered backgrounds', 'Show a fine checker pattern behind empty spaces.'],
  ['cursors', 'Classic cursors', 'Use the vintage arrow and pointing hand.'],
  ['pixelEverywhere', 'Pixel font everywhere', 'Changes how text sets and may move things around.'],
] as const

export function StyleSettings() {
  const fx = useFx()
  const hint = useId()
  if (!fx) return null
  const device = fx.tab.style
  const state = device.read()
  return (
    <Stack gap="sm">
      <Choice label="App style" options={styles} value={state.style} onChange={device.choose} />
      <SettingNotes>
        <FieldError
          message={
            state.saved ? null : 'Device storage is unavailable. This change lasts for this tab.'
          }
        />
      </SettingNotes>
      <Stack gap="none">
        {options.map(([key, label, text]) =>
          key === 'aprilFools' || state.style === 'vintage' || state.occasion ? (
            <SwitchRow
              key={key}
              hintId={`${hint}-${key}`}
              label={notAName(label)}
              hint={notAName(text)}
              checked={state.options[key]}
              onClick={() => device.change(key, !state.options[key])}
            />
          ) : null
        )}
      </Stack>
    </Stack>
  )
}

export function StyleNotice() {
  const fx = useFx()
  const occasion = fx?.tab.style.read().occasion
  if (!fx || !occasion) return null
  const device = fx.tab.style
  return (
    <Surface pad="sm" tone="low" gap="xs">
      <Row gap="xs" wrap>
        <p className="text-sm" role="status">
          {occasion === 'today' ? 'Vintage for today.' : 'Vintage for a minute.'}
        </p>
        <Button variant="tonal" onClick={() => device.choose('vintage')}>
          Keep it
        </Button>
        <Button
          onClick={() =>
            occasion === 'today' ? device.change('aprilFools', false) : device.stop()
          }
        >
          {occasion === 'today' ? 'Turn it off' : 'Undo'}
        </Button>
      </Row>
    </Surface>
  )
}
