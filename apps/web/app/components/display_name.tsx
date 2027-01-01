'use client'
import { Name, NameInput } from './name'
import { handleName } from '../lib/names'
import { Button } from './controls'
import { Row, Stack } from './layout'
import { useSettingText } from './settings_fields'
import { useEffect, useId, useRef } from 'react'
import { displayNameError } from '../lib/display_name'
import { useStore } from '../lib/store'
import { FieldError } from './ui'
import { fieldClassOf } from '../lib/controls'

export const nameRevealKey = (username: string) => `name:${username}`

export function DisplayNameField({ focus }: { focus: boolean }) {
  const saved = useStore(s => s.me?.display_name ?? '')
  const username = useStore(s => s.me?.username ?? '')
  const setDisplayName = useStore(s => s.setDisplayName)
  const { text, edit, save, error, done, busy } = useSettingText(saved)
  const ref = useRef<HTMLInputElement>(null)
  const id = useId()

  useEffect(() => {
    const el = ref.current
    if (!focus || !el) return
    el.scrollIntoView({ block: 'center' })
    el.focus({ preventScroll: true })
    el.select()
  }, [focus])

  return (
    <Stack
      as="form"
      gap="sm"
      onSubmit={e => {
        e.preventDefault()
        void save(setDisplayName, displayNameError(text))
      }}
    >
      <label htmlFor={id} className="text-sm text-on-surface-variant">
        Display name
      </label>
      <Row gap="sm" align="stretch" justify="end" wrap>
        <NameInput
          id={id}
          ref={ref}
          value={text}
          onChange={e => edit(e.target.value)}
          autoComplete="nickname"
          aria-invalid={error !== null}
          aria-describedby={error ? `${id}-hint ${id}-error` : `${id}-hint`}
          className={fieldClassOf({ basis: 48, wrong: error !== null }, false)}
        />
        <Button
          type="submit"
          variant="filled"
          size="md"
          disabled={busy || text.trim() === saved}
          place="shrink-0"
        >
          Save
        </Button>
      </Row>
      <p id={`${id}-hint`} className="text-xs wrap-anywhere text-on-surface-variant">
        You still sign in and get mentioned as <Name of={handleName(username)} before="@" />.
      </p>
      <FieldError id={`${id}-error`} message={error} />
      {done && !error && (
        <p role="status" className="text-xs text-on-surface-variant">
          Saved
        </p>
      )}
    </Stack>
  )
}
