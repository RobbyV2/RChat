'use client'

import { useState } from 'react'
import { ArrowDown, ArrowUp } from 'lucide-react'
import { FOLDER_NAME_MAX } from '../../lib/nav_layout'
import type { BrowserCard } from '../../lib/server_browser/source'
import { Button, IconButton } from '../controls'
import { Row, Stack } from '../layout'
import { NameInput, NameSelect } from '../name'

export function FolderPicker({ card, close }: { card: BrowserCard; close(): void }) {
  const [name, setName] = useState('')
  const options = card.organize?.()
  if (!options)
    return <p className="text-xs text-on-surface-variant">No other servers available.</p>
  return (
    <Stack gap="sm" text="sm">
      {!!options.destinations.length && (
        <NameSelect
          aria-label="Choose a sidebar folder"
          value=""
          onChange={e => {
            if (e.target.value === '') return
            options.destinations[Number(e.target.value)]?.apply()
            close()
          }}
        >
          <option value="" disabled>
            Choose a sidebar folder
          </option>
          {options.destinations.map((option, index) => (
            <option key={index} value={index}>
              {option.label}
            </option>
          ))}
        </NameSelect>
      )}
      {options.rename && (
        <Row
          as="form"
          gap="xs"
          onSubmit={e => {
            e.preventDefault()
            if (name.trim()) {
              options.rename?.(name)
              close()
            }
          }}
        >
          <NameInput
            aria-label="New folder name"
            maxLength={FOLDER_NAME_MAX}
            placeholder="Folder name"
            value={name}
            onChange={e => setName(e.target.value)}
          />
          <Button type="submit" disabled={!name.trim()}>
            Rename
          </Button>
        </Row>
      )}
    </Stack>
  )
}

export function Reorder({
  card,
  previous,
  next,
  failure,
}: {
  card: BrowserCard
  previous?: BrowserCard
  next?: BrowserCard
  failure(error: string | null): void
}) {
  const can = (other?: BrowserCard) =>
    other && other.actor === card.actor && other.pinned === card.pinned
  return (
    <Row gap="xs" justify="end">
      <IconButton
        size="sm"
        label="Move earlier"
        icon={ArrowUp}
        disabled={!can(previous)}
        onClick={() => {
          if (previous) failure(card.move(previous.key, false))
        }}
      />
      <IconButton
        size="sm"
        label="Move later"
        icon={ArrowDown}
        disabled={!can(next)}
        onClick={() => {
          if (next) failure(card.move(next.key, true))
        }}
      />
    </Row>
  )
}
