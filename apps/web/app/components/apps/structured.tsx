'use client'

import { useMemo } from 'react'
import { differences, type Structured } from '../../lib/apps/structured'
import type { Calculation } from '../../lib/apps/structured_values'
import { newTab } from '../../lib/apps/office'
import { Button } from '../controls'
import { Stack } from '../layout'
import { Masked, Note } from '../ui'
import { OfficeScene } from './office_scene'
import { OfficeSheet } from './office_sheet'
import { OfficeSlides } from './office_slides'

export function StructuredChanges({ mine, saved }: { mine: Structured; saved: Structured }) {
  const summary = useMemo(() => {
    const items = []
    for (const change of differences(mine, saved)) {
      if (items.length === 6) return items.join(', ') + ' and more'
      items.push(change)
    }
    return items.join(', ')
  }, [mine, saved])
  return summary ? (
    <Stack gap="xs" text="sm" role="alert">
      <strong>Differences to review</strong>
      <span className="wrap-anywhere">
        <Masked text={summary} />
      </span>
    </Stack>
  ) : null
}

// Render only the document controls. The live editor owns the revision,
// confirmation and save actions for both versions in the comparison.
export function StructuredDocument({
  value,
  onChange,
  calculation,
  calculate,
}: {
  value: Structured
  onChange?: (draft: Structured) => void
  calculation?: Calculation
  calculate?: () => void
}) {
  if ('tabs' in value) {
    return (
      <Stack gap="xs" place="min-w-0">
        {calculation?.status === 'pending' && <Note>Calculating saved cells…</Note>}
        {calculation?.status === 'failed' && (
          <Note>Showing local results. Server results are unavailable or out of date.</Note>
        )}
        <OfficeSheet
          tabs={value.tabs.length ? value.tabs : [newTab([])]}
          saved={calculation?.status === 'ready' ? calculation.values : undefined}
          onChange={onChange}
        />
        {calculate && (
          <Button
            place="self-start"
            disabled={calculation?.status === 'pending'}
            onClick={calculate}
          >
            Calculate on server
          </Button>
        )}
      </Stack>
    )
  }
  if ('slides' in value)
    return (
      <OfficeSlides
        slides={value.slides.length ? value.slides : [{ title: '', body: '' }]}
        onChange={onChange}
        presentable={false}
      />
    )
  return <OfficeScene shapes={value.shapes} onChange={onChange} />
}
