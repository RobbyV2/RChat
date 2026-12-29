'use client'

import { useState } from 'react'
import { nameOf, remoteFields } from '../../lib/apps/remote_protocol'
import { Button, Select, TextArea, TextField } from '../controls'
import { Row, Stack } from '../layout'
import { FieldError, Note } from '../ui'
import { appSummary, FieldGrid } from './view_layout'

// Open deliberately supplies no schema. Help a member prepare a typed change
// without deriving required fields, permissions or defaults from one row.
export function RemoteFields({
  source,
  change,
  existing,
  label,
  disabled,
}: {
  source: string
  change: (source: string) => void
  existing?: Record<string, unknown>
  disabled?: boolean
  label: 'New fields' | 'Changed fields only' | 'Arguments' | 'Signal values'
}) {
  const [key, select] = useState('')
  const [type, choose] = useState('text')
  const [text, enter] = useState('')
  const [error, fail] = useState<string | null>(null)
  const load = (field: string) => {
    select(field)
    const value = existing?.[field]
    const simple = typeof value === 'string' || typeof value === 'number'
    choose(simple ? typeof value : typeof value === 'boolean' ? String(value) : 'text')
    enter(simple ? String(value) : '')
    fail(null)
  }
  const apply = () => {
    try {
      const next = remoteFields(source)
      const name = nameOf(key)
      if (
        type === 'number' &&
        (!text.trim() ||
          !Number.isFinite(Number(text)) ||
          Math.abs(Number(text)) > Number.MAX_SAFE_INTEGER)
      )
        throw new Error('Enter a valid number.')
      next[name] =
        type === 'text'
          ? text
          : type === 'number'
            ? Number(text)
            : type === 'clear'
              ? null
              : type === 'true'
      change(JSON.stringify(next, null, 2))
      load('')
    } catch (e) {
      fail(e instanceof Error ? e.message : 'Check the field name and value.')
    }
  }
  return (
    <Stack as="fieldset" gap="xs" look="wrap-anywhere" disabled={disabled}>
      <details>
        <summary className={appSummary}>Add a field by name</summary>
        <Stack gap="xs">
          {existing && (
            <Select
              label="Copy a current value"
              value={Object.hasOwn(existing, key) ? key : ''}
              onChange={e => load(e.currentTarget.value)}
            >
              <option value="">Choose a field</option>
              {Object.keys(existing)
                .filter(k => ['string', 'boolean', 'number'].includes(typeof existing[k]))
                .map(k => (
                  <option key={k} value={k}>
                    {k}
                  </option>
                ))}
            </Select>
          )}
          <FieldGrid>
            <TextField
              label="Field name"
              value={key}
              autoComplete="off"
              onChange={e => select(e.currentTarget.value)}
            />
            <Select label="Value type" value={type} onChange={e => choose(e.currentTarget.value)}>
              <option value="text">Text</option>
              <option value="number">Number</option>
              <option value="true">Yes</option>
              <option value="false">No</option>
              {existing && <option value="clear">Clear field</option>}
            </Select>
          </FieldGrid>
          {(type === 'text' || type === 'number') && (
            <TextArea
              label="Field value"
              value={text}
              rows={2}
              onChange={e => enter(e.currentTarget.value)}
            />
          )}
          <Row gap="xs" wrap>
            <Button disabled={!key} variant="tonal" onClick={apply}>
              Add to draft
            </Button>
            <Note>Only fields in the JSON below will be sent.</Note>
          </Row>
          <FieldError message={error} />
        </Stack>
      </details>
      <TextArea
        label={label}
        mono
        rows={4}
        value={source}
        onChange={event => change(event.currentTarget.value)}
      />
    </Stack>
  )
}
