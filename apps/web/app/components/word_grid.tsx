'use client'

import { ask, asked } from '../lib/asks'
import { KeyRound, LayoutGrid, X } from 'lucide-react'
import type { PassKind } from '../lib/password'
import { ActionGrid, Grid, Row, Stack } from './layout'
import { Loaded, useAccountRequest } from './loaded'
import { Button, Chip, CardButton } from './controls'
import { badgeLabelLook } from '../lib/controls'
import { notAName } from '../lib/names'
import { ops } from '../lib/asks'

interface Props {
  words: string[]
  selected: string[]
  onChange: (selected: string[]) => void
}

export function WordGrid({ words, selected, onChange }: Props) {
  const toggle = (word: string) => {
    if (selected.includes(word)) onChange(selected.filter(w => w !== word))
    else if (selected.length < 7) onChange([...selected, word])
  }
  return (
    <Stack gap="md">
      <Grid cols="words" gap="sm">
        {words.map(word => {
          const idx = selected.indexOf(word)
          return (
            <CardButton
              key={word}
              onClick={() => toggle(word)}
              tone="outlined"
              pad="md"
              pressed={idx >= 0}
              place="relative"
            >
              <span className="w-full text-center wrap-anywhere">{word}</span>
              {idx >= 0 && (
                <span className="absolute -right-1 -top-1 flex size-4 items-center justify-center rounded-full bg-primary text-3xs leading-none font-medium text-on-primary">
                  <span className={badgeLabelLook}>{idx + 1}</span>
                </span>
              )}
            </CardButton>
          )
        })}
      </Grid>
      <Row gap="sm" wrap>
        {selected.map((word, i) => (
          <Button
            key={word}
            title={notAName(`Remove ${word}`)}
            label={notAName(`Remove ${i + 1}. ${word}`)}
            onClick={() => onChange(selected.filter(w => w !== word))}
            variant="tonal"
            place="max-w-full"
          >
            <span className="shrink-0 font-medium">{i + 1}.</span>
            <span className="min-w-0">{word}</span>
            <X size={12} aria-hidden className="shrink-0" />
          </Button>
        ))}
        <span role="status" className="flex min-h-8 items-center text-xs text-on-surface-variant">
          {selected.length}/7 words in order
        </span>
      </Row>
    </Stack>
  )
}

export function PassSwitch({
  value,
  onChange,
  label = 'Password type',
}: {
  value: PassKind
  onChange: (kind: PassKind) => void
  label?: string
}) {
  return (
    <ActionGrid label={label}>
      <Chip onClick={() => onChange('text')} on={value === 'text'} icon={KeyRound} plain>
        <span className="min-w-0 wrap-anywhere">Password</span>
      </Chip>
      <Chip onClick={() => onChange('words')} on={value === 'words'} icon={LayoutGrid} plain>
        <span className="min-w-0 wrap-anywhere">Word grid</span>
      </Chip>
    </ActionGrid>
  )
}

// The 20 words of `username` on the account's instance, to pick 7 from. `delayMs` waits for a
// name that is still being typed.
export function AccountWords({
  username,
  selected,
  onChange,
  delayMs,
}: {
  username: string
  selected: string[]
  onChange: (selected: string[]) => void
  delayMs?: number
}) {
  const load = useAccountRequest(
    () => asked(ask.call(ops.words, { path: { username } }), found => found.words),
    [username],
    {
      delayMs,
    }
  )
  return (
    <Loaded
      load={load}
      skeleton={<p className="text-sm text-on-surface-variant">Loading the 20 words</p>}
      what="the 20 words"
    >
      {words => (
        <WordGrid
          words={words}
          selected={selected.filter(word => words.includes(word))}
          onChange={onChange}
        />
      )}
    </Loaded>
  )
}
