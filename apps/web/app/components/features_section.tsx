'use client'

import { useState } from 'react'
import {
  features as featuresFeature,
  type FeatureRow,
  type PlaceFeatures,
} from '../lib/place/features'
import { featureAt, isUnsupported } from '../lib/place/feature'
import type { Place } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { notAName } from '../lib/names'
import { Stack } from './layout'
import { PageGroup, PageRow } from './settings_page'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { FieldError } from './ui'
import { featureRowId } from '../lib/server_settings_sections'

function Line({ children }: { children: string }) {
  return (
    <SettingNotes>
      <p className="text-xs text-on-surface-variant">{children}</p>
    </SettingNotes>
  )
}

function Switch({
  here,
  row,
  editable,
}: {
  here: PlaceFeatures
  row: FeatureRow
  editable: boolean
}) {
  const [error, setError] = useState<string | null>(null)
  return (
    <PageRow id={featureRowId(row.key)}>
      <div data-feature={row.key}>
        <SettingSwitch
          label={notAName(row.label)}
          hint={notAName(row.line)}
          value={row.on}
          disabled={!editable || row.above !== null}
          onChange={on => {
            setError(null)
            void here.set(row.key, on).then(setError)
          }}
        />
        {row.above !== null && <Line>{row.above}</Line>}
        {row.off !== null && <Line>{row.off}</Line>}
        <FieldError message={error} />
      </div>
    </PageRow>
  )
}

function Page({ here }: { here: PlaceFeatures & { page: NonNullable<PlaceFeatures['page']> } }) {
  const page = useLive(here.page)
  if (!page.ready) return null
  return (
    <Stack gap="xl" data-features-section>
      {!page.editable && <p className="text-sm text-on-surface-variant">{page.locked}</p>}
      {page.groups.map(g => (
        <PageGroup key={g.key} label={g.label}>
          {g.rows.map(row => (
            <Switch key={row.key} here={here} row={row} editable={page.editable} />
          ))}
        </PageGroup>
      ))}
    </Stack>
  )
}

// The features a server or a room turns on or off for everyone in it, by group. A feature off
// above it (on the site) shows off with the reason, and cannot change here.
export function FeaturesSection({ place }: { place: Place }) {
  const here = featureAt(featuresFeature, place)
  if (isUnsupported(here) || here.page === null) return null
  return <Page here={{ ...here, page: here.page }} />
}
