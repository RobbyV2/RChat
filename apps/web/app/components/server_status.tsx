'use client'

import { useId, type ReactNode } from 'react'
import { useStore } from '../lib/store'
import type { NameValue } from '../lib/names'
import { featureAt, isUnsupported } from '../lib/place/feature'
import type { Place } from '../lib/place/place'
import { constant } from '../lib/place/live'
import { useLive } from '../lib/place/react'
import { status } from '../lib/place/status'
import {
  FORCED_ONLINE,
  FORCED_ONLINE_NOTE,
  STATUS_CHOICES,
  STATUS_LABELS,
  statusChoice,
} from '../lib/place_presence'
import { Button, Select } from './controls'
import { Row, Stack } from './layout'
import { Name, useNameLabel } from './name'
import { notAName } from '../lib/label'

const NOTHING = constant(null)

// The "Per server" list under a status setting, the same for hosted servers and P2P servers:
// your servers, each with how it shows you while you are connected.
export function ServerStatusList({
  children,
  more,
}: {
  children: ReactNode
  more?: (() => void) | null
}) {
  return (
    <Stack data-server-status gap="2xs">
      <span className="text-sm text-on-surface-variant">Status per server</span>
      <p className="text-xs text-on-surface-variant">
        Default follows Appear offline. A server can show everyone who is connected.
      </p>
      <Stack as="ul" gap="xs">
        {children}
      </Stack>
      {more && (
        <Button onClick={more} place="self-start">
          Show more
        </Button>
      )}
    </Stack>
  )
}

export function ServerStatusRow({ place, name }: { place: Place; name: NameValue }) {
  const id = useId()
  const here = featureAt(status, place)
  const feature = isUnsupported(here) ? null : here
  const state = useLive(feature ? feature.state : NOTHING)
  const toast = useStore(s => s.showToast)
  const called = useNameLabel(name, 'this server')
  if (!feature || !state?.ready) return null
  return (
    <li className="flex min-h-10 items-center" data-status-row>
      <Row gap="md" lineGap="2xs" wrap place="flex-1">
        <Name
          of={name}
          look="min-w-0 max-w-full grow basis-32 text-sm wrap-anywhere text-on-surface"
        />
        {state.forced ? (
          <span
            id={id}
            title={FORCED_ONLINE_NOTE}
            className="max-w-full text-xs wrap-anywhere text-on-surface-variant"
            data-status-forced
          >
            {FORCED_ONLINE}
          </span>
        ) : (
          <Select
            place="ml-auto max-w-full shrink-0"
            id={id}
            label={notAName(`Your status in ${called}`)}
            labelShown={false}
            value={state.choice}
            onChange={e =>
              void feature.set(statusChoice(e.target.value)).then(error => {
                if (error) toast(error)
              })
            }
            size="sm"
          >
            {STATUS_CHOICES.map(choice => (
              <option key={choice} value={choice}>
                {STATUS_LABELS[choice]}
              </option>
            ))}
          </Select>
        )}
      </Row>
    </li>
  )
}
