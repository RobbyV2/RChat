'use client'

import { useRef, useState, type ClipboardEvent, type KeyboardEvent } from 'react'
import {
  PHRASE_LENGTH,
  P2P_PHRASE_LENGTH,
  enterAction,
  expand,
  normalize,
  parseQr,
  phraseProblem,
  spread,
  suggest,
  typeInto,
} from '../../lib/backup_phrase'
import { QrScan } from '../p2p/qr_scan'
import { Button } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { bareFieldCls, FieldError } from '../ui'
import { RevealToggle, SECRET, useReveal } from './reveal'

export function PhraseHints({
  hints,
  secret,
  onPick,
}: {
  hints: string[]
  secret: boolean
  onPick: (word: string) => void
}) {
  return (
    <Row role="group" aria-label="Suggestions" gap="2xs" wrap>
      {hints.map(w => (
        <Button
          key={w}
          onMouseDown={e => e.preventDefault()}
          onClick={() => onPick(w)}
          variant="tonal"
        >
          <span className={`${secret ? SECRET : ''} font-mono`}>{w}</span>
        </Button>
      ))}
    </Row>
  )
}

type PhraseProps = {
  onWords: (w: string[] | null) => void
  label: string
  p2p?: boolean
}

// Typing, pasting and scanning all return checked words or null.
export function PhraseInput(props: PhraseProps) {
  return <PhraseFields key={props.p2p ? 'p2p' : 'account'} {...props} />
}

function PhraseFields({ onWords, label, p2p = false }: PhraseProps) {
  const reveal = useReveal()
  const length = p2p ? P2P_PHRASE_LENGTH : PHRASE_LENGTH
  const empty = () => Array<string>(length).fill('')
  const [slots, setSlots] = useState(empty)
  const [overflow, setOverflow] = useState(false)
  const [focus, setFocus] = useState<number | null>(null)
  const [scanNote, setScanNote] = useState<string | null>(null)
  const fields = useRef<(HTMLInputElement | null)[]>([])
  const current = useRef({ slots, overflow: false })

  // Moving focus runs the old field's blur at once, before React renders, so handlers read the
  // state from here.
  const update = (next: string[], over = false) => {
    current.current = { slots: next, overflow: over }
    setSlots(next)
    setOverflow(over)
    onWords(over ? null : normalize(next.join(' '), p2p))
  }
  const focusAt = (i: number) => fields.current[i]?.focus()
  const setSlot = (i: number, word: string) =>
    update(current.current.slots.map((s, j) => (j === i ? word : s)))

  const onChange = (i: number, value: string) => {
    setScanNote(null)
    const typed = typeInto(current.current.slots, i, value)
    update(typed.slots, typed.overflow)
    if (typed.next !== null) focusAt(typed.next)
  }

  const onPaste = (i: number, e: ClipboardEvent<HTMLInputElement>) => {
    e.preventDefault()
    setScanNote(null)
    const { slots: next, overflow: over } = spread(
      current.current.slots,
      i,
      e.clipboardData.getData('text')
    )
    update(next, over)
    const nextEmpty = next.findIndex((s, j) => j > i && !s)
    if (nextEmpty !== -1) focusAt(nextEmpty)
  }

  // A unique 4-letter start becomes its word, in view. It is not an edit, so a pending overflow
  // message stays.
  const onBlur = (i: number) => {
    setFocus(f => (f === i ? null : f))
    const { slots: now, overflow: over } = current.current
    const word = expand(now[i])
    if (word && word !== now[i])
      update(
        now.map((s, j) => (j === i ? word : s)),
        over
      )
  }

  const choose = (i: number, word: string) => {
    setSlot(i, word)
    if (i < length - 1) focusAt(i + 1)
  }

  const onKey = (i: number, e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') {
      const action = enterAction(current.current.slots, i)
      if (action === 'submit') return
      e.preventDefault()
      if (action === 'next') focusAt(i + 1)
      else choose(i, action.take)
    } else if (e.key === 'Backspace' && !current.current.slots[i] && i > 0) {
      e.preventDefault()
      focusAt(i - 1)
    }
  }

  const onScan = (text: string) => {
    const words = parseQr(text, p2p)
    if (!words)
      return setScanNote(
        p2p ? "That QR code isn't a P2P identity" : "That QR code isn't a backup phrase"
      )
    setScanNote(null)
    update(words)
  }

  const typed = focus === null ? '' : slots[focus]
  const hints = typed ? suggest(typed) : []
  const showHints = hints.length > 0 && !(hints.length === 1 && hints[0] === typed)
  const secret = reveal.hidden ? SECRET : ''

  return (
    <Stack as="fieldset" gap="sm">
      <legend className="text-sm font-medium text-on-surface">{label}</legend>
      <Grid cols="phrase" gap="sm">
        {slots.map((s, i) => {
          const bad = !!s && focus !== i && expand(s) === null
          return (
            <Surface
              as="label"
              key={i}
              pad="sm"
              inset="sides"
              gap="xs"
              row
              tone="plain"
              radius="lg"
              look={bad ? 'edge-error' : 'edge-outline focus-within:edge-primary'}
              place="min-w-0"
            >
              <span className="w-5 shrink-0 text-right text-xs text-on-surface-variant tabular-nums">
                {i + 1}
              </span>
              <input
                ref={el => {
                  fields.current[i] = el
                }}
                aria-label={`Word ${i + 1}`}
                aria-invalid={bad || undefined}
                autoComplete="off"
                autoCorrect="off"
                autoCapitalize="none"
                spellCheck={false}
                enterKeyHint={i < length - 1 ? 'next' : 'done'}
                value={s}
                onChange={e => onChange(i, e.target.value)}
                onPaste={e => onPaste(i, e)}
                onFocus={() => setFocus(i)}
                onBlur={() => onBlur(i)}
                onKeyDown={e => onKey(i, e)}
                className={`${secret} ${bareFieldCls} app-target font-mono text-on-surface`}
              />
            </Surface>
          )
        })}
      </Grid>
      {focus !== null && showHints && (
        <PhraseHints hints={hints} secret={reveal.hidden} onPick={w => choose(focus, w)} />
      )}
      <FieldError message={phraseProblem(slots, overflow, focus)} />
      <QrScan onCode={onScan} label={p2p ? 'P2P identity QR code' : 'Backup phrase QR code'} />
      {(reveal.streamer || slots.some(Boolean)) && (
        <Row gap="2xs" align="stretch" wrap>
          <RevealToggle reveal={reveal} />
          {slots.some(Boolean) && <Button onClick={() => update(empty())}>Clear</Button>}
        </Row>
      )}
      {scanNote && <p className="text-xs text-error">{scanNote}</p>}
    </Stack>
  )
}
