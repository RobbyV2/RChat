'use client'

import { useState } from 'react'
import type { AppClient, AppRecord, Field } from '../../lib/apps/installed'
import { deck, MAX_TEXT, newTab, scene, workbook } from '../../lib/apps/office'
import { Button } from '../controls'
import { Stack } from '../layout'
import { FieldError, Note } from '../ui'
import { OfficeHistory } from './office_history'
import { OfficeScene } from './office_scene'
import { OfficeSheet } from './office_sheet'
import { OfficeSlides } from './office_slides'
import { OfficeText } from './office_text'

interface DocumentProps {
  field: Field
  value: unknown
  onChange?: (value: unknown) => void
}

interface OfficeProps extends DocumentProps {
  appId?: number
  record?: AppRecord
  client?: AppClient
  onSaved?: () => void
}

// Only an absent value is initialized. If a newer or malformed document does
// not match a known shape, editing a partial interpretation could destroy data.
function Document({ field, value, onChange, saved }: DocumentProps & { saved?: string[][] }) {
  const empty = value == null || value === ''
  const doc = field.doc
  switch (doc?.kind) {
    case 'sheet': {
      const parsed = workbook.parse(empty ? { tabs: [] } : value)
      if (!parsed.ok) break
      const { tabs } = parsed.value
      return (
        <OfficeSheet tabs={tabs.length ? tabs : [newTab([])]} saved={saved} onChange={onChange} />
      )
    }
    case 'slides': {
      const parsed = deck.parse(empty ? { slides: [] } : value)
      if (!parsed.ok) break
      const { slides } = parsed.value
      return (
        <OfficeSlides
          slides={slides.length ? slides : [{ title: '', body: '' }]}
          onChange={onChange}
        />
      )
    }
    case 'scene': {
      const parsed = scene.parse(empty ? { shapes: [] } : value)
      if (!parsed.ok) break
      return <OfficeScene shapes={parsed.value.shapes} onChange={onChange} />
    }
    case 'text':
    case 'rich': {
      if (value != null && typeof value !== 'string') break
      const markdown = doc.kind === 'rich' || ('language' in doc && doc.language === 'markdown')
      return <OfficeText text={value ?? ''} markdown={markdown} onChange={onChange} />
    }
  }
  return (
    <Stack gap="xs">
      <Note>This document cannot be edited in this format.</Note>
      {typeof value === 'string' && <OfficeText text={value} markdown={false} />}
    </Stack>
  )
}

export function OfficeField(props: OfficeProps) {
  const { appId, record, field } = props
  const key = JSON.stringify([appId, record?.id, record?.version, field.name, field.doc?.kind])
  return <OfficeView key={key} {...props} />
}

function OfficeView({ field, value, onChange, appId, record, client, onSaved }: OfficeProps) {
  const [error, setError] = useState<string | null>(null)
  const [calculated, setCalculated] = useState<string[][]>()
  const dirty = !!record && value !== record.values[field.name]
  const change = (next: unknown) => {
    const limit = field.doc?.max_kib ? Math.min(MAX_TEXT, field.doc.max_kib * 1024) : MAX_TEXT
    const text = typeof next === 'string' && !field.doc?.max_kib ? next : JSON.stringify(next)
    if (text.length * 3 > limit && new TextEncoder().encode(text).length > limit)
      return setError(`This change would exceed the document limit of ${limit / 1024} KiB.`)
    setError(null)
    onChange?.(next)
  }
  return (
    <Stack gap="sm" place="min-w-0">
      <Document
        field={field}
        value={value}
        onChange={onChange && change}
        saved={dirty ? undefined : calculated}
      />
      <FieldError message={error} />
      {appId !== undefined && client && record && (
        <OfficeHistory
          appId={appId}
          client={client}
          record={record}
          field={field}
          dirty={dirty}
          onCalculated={setCalculated}
          onSaved={onChange && onSaved}
          preview={snapshot => <Document field={field} value={snapshot} />}
        />
      )}
      {field.doc?.kind === 'sheet' && onChange && record?.values[field.name] == null && (
        <Stack gap="xs">
          <Note>Save a sheet before importing or exporting XLSX files.</Note>
          {value == null && (
            <Button place="self-start" onClick={() => change({ tabs: [newTab([])] })}>
              Start with a blank sheet
            </Button>
          )}
        </Stack>
      )}
    </Stack>
  )
}
