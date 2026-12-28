'use client'

import { memo } from 'react'
import { formatDateBanner, localDayKey } from '../lib/date_dividers'
import { Inset } from './layout'

// The line above the first message of a calendar day, with the full date.
export const DateDivider = memo(function DateDivider({ at }: { at: number }) {
  const ms = at * 1000
  const day = localDayKey(ms)
  const label = formatDateBanner(ms)
  return (
    <Inset
      role="separator"
      aria-label={label}
      data-date-divider={day}
      row
      pad="md"
      inset="line"
      gap="sm"
      look="select-none"
    >
      <div className="h-px flex-1 bg-outline-variant/60" />
      <time
        dateTime={day}
        className="min-w-0 text-center text-xs font-medium wrap-anywhere text-on-surface-variant"
      >
        {label}
      </time>
      <div className="h-px flex-1 bg-outline-variant/60" />
    </Inset>
  )
})
