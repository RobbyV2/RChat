'use client'

import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Plus } from 'lucide-react'
import { useLayoutEffect, useMemo, useRef, useState } from 'react'
import {
  columnName,
  MAX_CELLS,
  MAX_INPUT,
  MAX_TABS,
  newTab,
  position,
  setCell,
  validName,
  type Cell,
  type Tab,
} from '../../lib/apps/office'
import { calculate, readCsv, writeCsv } from '../../lib/apps/office_sheet'
import { enterKey } from '../../lib/keys'
import { notAName } from '../../lib/label'
import { useMask } from '../../lib/store'
import { Button, Chip, IconButton, TextArea, TextField } from '../controls'
import { Row, Stack } from '../layout'
import { FieldError, Masked, Note } from '../ui'
import { OfficeFiles } from './office_files'
import { appSummary } from './view_layout'

const ROWS = 12
const COLS = 8

// Page by coordinates so even a single cell at the far corner stays cheap to
// display. The evaluator always sees the complete tab, including off-screen cells.
function Grid({
  tab,
  saved,
  full,
  change,
}: {
  tab: Tab
  saved?: string[]
  full: boolean
  change?: (next: Tab) => void
}) {
  const grid = useMemo(() => calculate(tab, saved), [tab, saved])
  const mask = useMask()
  const [start, setStart] = useState([1, 1])
  const [row, col] = start
  const table = useRef<HTMLTableElement>(null)
  const destination = useRef<[number, number] | null>(null)
  const [go, setGo] = useState('')
  const [focused, setFocused] = useState('')
  const [formulas, setFormulas] = useState(false)
  const [listStart, setListStart] = useState(0)
  const [error, setError] = useState<string | null>(null)
  const cols = Array.from({ length: COLS }, (_, i) => columnName(col + i))
  const rows = Array.from({ length: ROWS }, (_, i) => row + i)

  useLayoutEffect(() => {
    const point = destination.current
    if (!point) return
    destination.current = null
    const cell = table.current?.rows[point[0] - row + 1]?.cells[point[1] - col + 1]
    const target = cell?.querySelector('textarea') ?? cell
    target?.focus({ preventScroll: true })
    target?.scrollIntoView({ block: 'center', inline: 'center' })
  }, [start, row, col])

  function jump(address = go) {
    const point = position(address.trim().toUpperCase())
    if (!point) return setError('Enter a cell address such as B17.')
    destination.current = point
    setError(null)
    setStart(point.map((n, i) => n - ((n - 1) % (i ? COLS : ROWS))))
    setGo('')
  }

  return (
    <Stack gap="xs">
      <Row gap="xs" wrap>
        <TextField
          label="Go to cell"
          labelShown={false}
          size="sm"
          fill={false}
          width={28}
          maxLength={10}
          value={go}
          placeholder="A1"
          onChange={e => setGo(e.currentTarget.value)}
          onKeyDown={e => {
            if (enterKey(e)) {
              e.preventDefault()
              jump()
            }
          }}
        />
        <Button onClick={() => jump()}>Go</Button>
        <Chip on={formulas} onClick={() => setFormulas(!formulas)}>
          Show inputs
        </Chip>
      </Row>
      <Row gap="xs" wrap>
        <IconButton
          icon={ArrowLeft}
          label="Previous columns"
          disabled={col === 1}
          onClick={() => setStart([row, col - COLS])}
        />
        <IconButton
          icon={ArrowRight}
          label="Next columns"
          disabled={col + COLS > 16384}
          onClick={() => setStart([row, col + COLS])}
        />
        <span className="text-xs tabular-nums" aria-live="polite">
          {cols[0]}
          {row}–{cols.at(-1)}
          {Math.min(row + ROWS - 1, 1048576)}
        </span>
        <IconButton
          icon={ArrowUp}
          label="Previous rows"
          disabled={row === 1}
          onClick={() => setStart([row - ROWS, col])}
        />
        <IconButton
          icon={ArrowDown}
          label="Next rows"
          disabled={row + ROWS > 1048576}
          onClick={() => setStart([row + ROWS, col])}
        />
      </Row>
      <FieldError message={error} />
      <div className="max-h-80 overflow-auto rounded-xl border border-outline-variant">
        <table ref={table} className="w-full border-collapse text-sm tabular-nums">
          <caption className="sr-only">{mask(tab.name)}</caption>
          <thead className="sticky top-0 z-10 bg-surface-container-high">
            <tr>
              <th />
              {cols.map(c => (
                <th key={c} scope="col" className="md-cell">
                  {c}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows
              .filter(r => r <= 1048576)
              .map(r => (
                <tr key={r}>
                  <th
                    scope="row"
                    className="md-cell sticky left-0 bg-surface-container-high text-xs"
                  >
                    {r}
                  </th>
                  {cols.map(c => {
                    const at = c + r
                    const input = grid.inputs.get(at) ?? ''
                    const display = formulas || focused === at ? input : grid.display(at)
                    return (
                      <td key={at} tabIndex={-1} className="min-w-28 border border-outline-variant">
                        {change ? (
                          <TextArea
                            label={notAName(at)}
                            labelShown={false}
                            size="sm"
                            resize="none"
                            rows={focused === at ? 2 : 1}
                            spellCheck={false}
                            maxLength={MAX_INPUT}
                            value={focused === at ? input : mask(display)}
                            onFocus={() => setFocused(at)}
                            onBlur={() => setFocused('')}
                            onChange={e => {
                              if (!grid.inputs.has(at) && full)
                                return setError(
                                  'This workbook is full. Clear a cell before adding another.'
                                )
                              setError(null)
                              change(setCell(tab, at, e.currentTarget.value))
                            }}
                            onKeyDown={e => {
                              if (!enterKey(e) || e.shiftKey) return
                              e.preventDefault()
                              if (r < 1048576) jump(c + (r + 1))
                            }}
                          />
                        ) : (
                          <div className="md-cell min-h-8 max-w-72 whitespace-pre-wrap wrap-anywhere">
                            <Masked text={display} />
                          </div>
                        )}
                      </td>
                    )
                  })}
                </tr>
              ))}
          </tbody>
        </table>
      </div>
      {change && (
        <Note>Start a formula with =, for example =SUM(A1:A5). Shift+Enter adds a line.</Note>
      )}
      {tab.cells.length > 0 && (
        <details>
          <summary className={appSummary}>Filled cells ({tab.cells.length})</summary>
          <Stack gap="xs" look="max-h-64 overflow-auto">
            {tab.cells.slice(listStart, listStart + ROWS).map(({ at, input }) => (
              <Row key={at} gap="xs">
                <Button place="shrink-0" onClick={() => jump(at)}>
                  {at}
                </Button>
                <span className="whitespace-pre-wrap wrap-anywhere">
                  <Masked text={input} />
                </span>
              </Row>
            ))}
            {(listStart > 0 || tab.cells.length > ROWS) && (
              <Row gap="xs" wrap>
                <Button disabled={listStart === 0} onClick={() => setListStart(listStart - ROWS)}>
                  Previous cells
                </Button>
                <Button
                  disabled={listStart + ROWS >= tab.cells.length}
                  onClick={() => setListStart(listStart + ROWS)}
                >
                  More cells
                </Button>
              </Row>
            )}
          </Stack>
        </details>
      )}
    </Stack>
  )
}

export function OfficeSheet({
  tabs,
  onChange,
  saved,
}: {
  tabs: Tab[]
  saved?: string[][]
  onChange?: (next: { tabs: Tab[] }) => void
}) {
  const [active, setActive] = useState(0)
  const mask = useMask()
  const index = Math.min(active, tabs.length - 1)
  const tab = tabs[index]
  const total = tabs.reduce((count, tab) => count + tab.cells.length, 0)
  const [name, setName] = useState<string | null>(null)
  // A live update can replace the selected tab between the two clicks.
  const [removing, setRemoving] = useState<Tab | null>(null)
  const choose = (next: number) => {
    setName(null)
    setRemoving(null)
    setActive(next)
  }
  const edit = (next: Tab) => onChange?.({ tabs: tabs.map((t, i) => (i === index ? next : t)) })
  const add = (cells: Cell[]) => {
    if (tabs.length >= MAX_TABS) throw new Error('This workbook has too many sheets.')
    if (total + cells.length > MAX_CELLS)
      throw new Error('This workbook would have too many cells.')
    onChange?.({ tabs: [...tabs, newTab(tabs, cells)] })
    choose(tabs.length)
  }
  const unique =
    name !== null &&
    validName(name) &&
    tabs.every((t, i) => i === index || t.name.toLowerCase() !== name.toLowerCase())
  return (
    <Stack gap="sm" place="min-w-0">
      <Row gap="xs" wrap>
        {tabs.map((t, i) => (
          <Chip key={t.name} on={index === i} onClick={() => choose(i)}>
            {mask(t.name)}
          </Chip>
        ))}
        {onChange && (
          <Button icon={Plus} disabled={tabs.length >= MAX_TABS} onClick={() => add([])}>
            Add sheet
          </Button>
        )}
      </Row>
      {onChange && (
        <Row gap="xs" wrap>
          {name !== null ? (
            <>
              <TextField
                label="Sheet name"
                maxLength={31}
                value={name}
                wrong={!unique}
                onChange={e => setName(e.currentTarget.value)}
              />
              <Button
                disabled={!unique}
                onClick={() => {
                  edit({ ...tab, name })
                  setName(null)
                }}
              >
                Apply name
              </Button>
              <Button onClick={() => setName(null)}>Cancel</Button>
              {!unique && <Note>Choose a valid, unique sheet name.</Note>}
            </>
          ) : removing === tab ? (
            <>
              <Button
                variant="danger"
                onClick={() => {
                  onChange({ tabs: tabs.filter((_, i) => i !== index) })
                  choose(Math.max(0, index - 1))
                }}
              >
                Delete this sheet and its cells
              </Button>
              <Button onClick={() => setRemoving(null)}>Cancel</Button>
            </>
          ) : (
            <>
              <Button onClick={() => setName(tab.name)}>Rename sheet</Button>
              {tabs.length > 1 && (
                <Button variant="danger" onClick={() => setRemoving(tab)}>
                  Delete sheet
                </Button>
              )}
            </>
          )}
        </Row>
      )}
      {saved && <Note>Computed on the server</Note>}
      <Grid
        key={tab.name}
        tab={tab}
        saved={saved?.[index]}
        full={total >= MAX_CELLS}
        change={onChange && edit}
      />
      <OfficeFiles
        format="CSV"
        read={() => writeCsv(tab, saved?.[index])}
        apply={onChange && tabs.length < MAX_TABS ? text => add(readCsv(text)) : undefined}
      />
    </Stack>
  )
}
