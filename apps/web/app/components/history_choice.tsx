'use client'

import { useId } from 'react'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { HISTORY_CHOICES, history as historyFeature, type History } from '../lib/place/history'
import type { Place } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { Row, Stack } from './layout'
import { sectionCls } from './ui'

function Body({ history }: { history: History }) {
  const state = useLive(history.state)
  const name = useId()
  if (!state.ready) return null
  return (
    <Stack gap="md" data-history={state.choice}>
      <p className={sectionCls}>History for new members</p>
      <Stack
        as="fieldset"
        gap="sm"
        disabled={state.locked !== null}
        title={state.locked ?? undefined}
      >
        <legend className="sr-only">History for new members</legend>
        {HISTORY_CHOICES.map(c => (
          <label key={c.value} className="flex cursor-pointer text-sm">
            <Row as="span" gap="sm" align="start">
              <input
                type="radio"
                name={name}
                checked={state.choice === c.value}
                onChange={() => history.set(c.value)}
                className="accent-primary"
              />
              <Stack as="span" gap="3xs">
                <span className="text-on-surface">{c.label}</span>
                <span className="text-xs text-on-surface-variant">{c.hint}</span>
              </Stack>
            </Row>
          </label>
        ))}
      </Stack>
      <p className="text-xs text-on-surface-variant">{state.locked ?? state.note}</p>
    </Stack>
  )
}

// What new members read of what came before they joined, for a server on either side.
export function HistoryChoice({ place }: { place: Place }) {
  const here = featureAt(historyFeature, place)
  return isUnsupported(here) ? null : <Body history={here} />
}
