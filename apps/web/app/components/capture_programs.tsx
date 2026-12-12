'use client'

import { useCallback, useEffect, useId, useRef, useState, useSyncExternalStore } from 'react'
import {
  addPrograms,
  programOptions,
  MAX_PROGRAM_NAME,
  MAX_PROGRAMS,
  programRows,
  type CaptureSelection,
  type ProgramName,
  type RunningChoices,
} from '../lib/capture_programs'
import {
  followCapture,
  programsSaved,
  scanFailed,
  setFollowCapture,
  watchFollowCapture,
} from '../lib/capture_watch'
import { listen, shell } from '../lib/platform/desktop'
import { useStore } from '../lib/store'
import { Button, CheckRow } from './controls'
import { Row, Stack } from './layout'
import { Loaded, useRequest } from './loaded'
import { SettingNotes, SettingRow, SettingSwitch } from './settings_fields'
import { Dialog, FieldError, fieldCls } from './ui'

const note = 'text-xs text-on-surface-variant'
const PAGE = 6

function Running({
  choices,
  selected,
  add,
  back,
}: {
  choices: RunningChoices
  selected: readonly ProgramName[]
  add: (...names: ProgramName[]) => void
  back: () => void
}) {
  const [query, setQuery] = useState('')
  const [page, setPage] = useState(0)
  const [picked, setPicked] = useState<ProgramName[]>([])
  const room = MAX_PROGRAMS - selected.length
  const rows = programRows(choices.names, selected, query)
  const start = page * PAGE
  return (
    <Stack gap="md">
      <Stack as="label" gap="xs">
        <span className="text-sm font-medium text-on-surface">Running programs</span>
        <input
          autoFocus
          autoComplete="off"
          spellCheck={false}
          className={fieldCls}
          type="search"
          placeholder="Find a program"
          value={query}
          maxLength={MAX_PROGRAM_NAME}
          onChange={event => {
            setQuery(event.target.value)
            setPage(0)
          }}
        />
      </Stack>
      <Stack gap="none">
        {rows.slice(start, start + PAGE).map(name => (
          <CheckRow
            key={name}
            label={<bdi className="break-all">{name}</bdi>}
            checked={picked.includes(name)}
            disabled={picked.length >= room && !picked.includes(name)}
            onChange={on =>
              setPicked(current => (on ? [...current, name] : current.filter(n => n !== name)))
            }
          />
        ))}
        {rows.length === 0 && (
          <p role="status" className={note}>
            {query.trim() ? 'No matching programs.' : 'No other programs found.'} Go back to add a
            name.
          </p>
        )}
      </Stack>
      {rows.length > PAGE && (
        <Row gap="sm" wrap justify="between">
          <Button disabled={page === 0} onClick={() => setPage(page - 1)}>
            Previous
          </Button>
          <span role="status" className="text-xs text-on-surface-variant tabular-nums">
            {start + 1}–{Math.min(start + PAGE, rows.length)} of {rows.length}
          </span>
          <Button disabled={start + PAGE >= rows.length} onClick={() => setPage(page + 1)}>
            Next
          </Button>
        </Row>
      )}
      {choices.limited && (
        <p className={note}>Showing the first 256 names. You can also type a name.</p>
      )}
      <p role="status" className="text-xs text-on-surface-variant tabular-nums">
        {picked.length} of {room} available slots selected
      </p>
      <Row gap="sm" wrap justify="end">
        <Button size="md" onClick={back}>
          Back to selection
        </Button>
        <Button size="md" variant="filled" disabled={!picked.length} onClick={() => add(...picked)}>
          Add selected
        </Button>
      </Row>
    </Stack>
  )
}

function Selection({ initial, close }: { initial: CaptureSelection; close: () => void }) {
  const [selected, setSelected] = useState(initial.selected)
  const listed = programOptions(initial, selected)
  const [choices, setChoices] = useState<RunningChoices | null>(null)
  const [text, setText] = useState('')
  const [problem, setProblem] = useState<string | null>(null)
  const [inputError, setInputError] = useState<string | null>(null)
  const [pending, setPending] = useState<'list' | 'save' | null>(null)
  const field = useRef<HTMLInputElement>(null)
  const id = useId()
  const full = selected.length >= MAX_PROGRAMS
  const busy = pending !== null
  const add = (...names: string[]) => {
    const next = addPrograms(initial, selected, names)
    setChoices(null)
    if ('error' in next) {
      setInputError(next.error)
      field.current?.focus()
      return
    }
    setSelected(next.selected)
    setText('')
    setProblem(null)
    setInputError(null)
  }
  const list = async () => {
    setPending('list')
    setProblem(null)
    try {
      setChoices(await shell.runningPrograms())
    } catch {
      setProblem('Couldn’t list running programs. Try again or type a name.')
    } finally {
      setPending(null)
    }
  }
  const save = async () => {
    if (busy || !selected.length) return
    if (text.trim()) {
      setInputError('Add this program or clear the field before saving.')
      field.current?.focus()
      return
    }
    setPending('save')
    setProblem(null)
    try {
      if (!(await shell.setCapturePrograms(selected))) {
        setPending(null)
        return
      }
      programsSaved()
      close()
    } catch {
      setProblem('Couldn’t save your selection. Try again.')
      setPending(null)
    }
  }

  if (choices)
    return <Running choices={choices} selected={selected} add={add} back={() => setChoices(null)} />
  return (
    <Stack gap="lg">
      <Stack gap="xs">
        <label htmlFor={id} className="text-sm text-on-surface">
          Program name
        </label>
        <Row
          as="form"
          gap="sm"
          onSubmit={event => {
            event.preventDefault()
            if (!full && !busy) add(text)
          }}
        >
          <input
            ref={field}
            autoFocus
            id={id}
            className={fieldCls}
            value={text}
            onChange={event => {
              setText(event.target.value)
              setInputError(null)
            }}
            aria-describedby={inputError ? id + '-error' : id + '-hint'}
            aria-invalid={!!inputError}
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            maxLength={MAX_PROGRAM_NAME}
            disabled={busy || full}
          />
          <Button type="submit" size="md" variant="tonal" disabled={busy || full}>
            Add
          </Button>
        </Row>
        <FieldError id={id + '-error'} message={inputError} />
        <p id={id + '-hint'} className={note}>
          Use the executable name, including .exe on Windows. Names stay on this computer.
        </p>
        <Button
          size="md"
          place="self-start"
          disabled={full || busy || !!text.trim()}
          onClick={() => void list()}
        >
          {pending === 'list' ? 'Waiting for permission…' : 'Choose running programs'}
        </Button>
      </Stack>
      <Stack gap="none">
        <p role="status" className="text-sm font-medium text-on-surface tabular-nums">
          {selected.length} of {MAX_PROGRAMS} selected
        </p>
        {listed.map(name => (
          <CheckRow
            key={name}
            checked={selected.includes(name)}
            disabled={busy || (full && !selected.includes(name))}
            label={<bdi className="break-all">{name}</bdi>}
            onChange={on => {
              if (on) add(name)
              else setSelected(selected.filter(n => n !== name))
              setProblem(null)
            }}
          />
        ))}
        {!selected.length && <p className={note}>Select at least one program.</p>}
        {full && <p className={note}>Clear a selection to add another program.</p>}
      </Stack>
      <FieldError message={problem} />
      <Row gap="sm" wrap justify="end">
        <Button
          place="mr-auto"
          disabled={busy}
          onClick={() => {
            setSelected(initial.families.map(f => f.name))
            setText('')
            setInputError(null)
            setProblem(null)
          }}
        >
          Use defaults
        </Button>
        <Button size="md" disabled={busy} onClick={close}>
          Cancel
        </Button>
        <Button
          variant="filled"
          size="md"
          disabled={busy || !selected.length}
          busy={pending === 'save'}
          onClick={() => void save()}
        >
          Save selection
        </Button>
      </Row>
    </Stack>
  )
}

function ProgramDialog({ close }: { close: () => void }) {
  const load = useRequest(shell.capturePrograms, [])
  // Drop every displayed name and pending draft when the window leaves the screen.
  useEffect(() => {
    const hide = () => {
      if (document.hidden) close()
    }
    if (document.hidden) {
      close()
      return
    }
    const off = listen('window-hiding', close)
    document.addEventListener('visibilitychange', hide)
    window.addEventListener('pagehide', close)
    return () => {
      document.removeEventListener('visibilitychange', hide)
      window.removeEventListener('pagehide', close)
      void off.then(
        stop => stop(),
        () => {}
      )
    }
  }, [close])
  return (
    <Dialog title="Streamer mode programs" layer="confirm" onClose={close}>
      <Loaded load={load} what="saved programs">
        {initial => <Selection initial={initial} close={close} />}
      </Loaded>
    </Dialog>
  )
}

function Programs({ privateMode }: { privateMode: boolean }) {
  const [open, setOpen] = useState(false)
  const close = useCallback(() => setOpen(false), [])
  return (
    <>
      <SettingRow
        title="Streamer mode programs"
        line={
          privateMode
            ? 'Opening the list shows program names on your screen.'
            : 'Starts with OBS Studio and XSplit. You can add or remove programs.'
        }
        end={
          <Button size="md" variant="tonal" onClick={() => setOpen(true)}>
            {privateMode ? 'Show programs' : 'Choose programs'}
          </Button>
        }
      />
      {open && <ProgramDialog close={close} />}
    </>
  )
}

export function CapturePrograms() {
  const on = useSyncExternalStore(watchFollowCapture, followCapture.read, () => false)
  const failed = useSyncExternalStore(watchFollowCapture, scanFailed, () => false)
  const streamer = useStore(s => s.streamer)
  const [error, setError] = useState(false)
  return (
    <>
      <SettingSwitch
        label="Turn on streamer mode when a selected program runs"
        hint="Checks every 10 seconds. When all selected programs stop, your previous setting returns unless you changed it."
        value={on}
        onChange={value => setError(!setFollowCapture(value))}
      />
      {(error || (on && failed)) && (
        <SettingNotes>
          <FieldError
            message={
              error
                ? 'Couldn’t save the setting.'
                : 'Can’t check programs. Turn on streamer mode manually to hide names.'
            }
          />
        </SettingNotes>
      )}
      <Programs key={streamer ? 'hidden' : 'shown'} privateMode={streamer} />
    </>
  )
}
