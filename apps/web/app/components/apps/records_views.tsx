'use client'

import { useState } from 'react'
import type { AppRecord, Collection, Field } from '../../lib/apps/installed'
import {
  canEdit,
  chartValues,
  compareValues,
  labelOf,
  masked,
  recordGroups,
  recordTitle,
  valueOf,
  visibleFields,
  type viewHints,
} from '../../lib/apps/records'
import { notAName } from '../../lib/label'
import { useMask } from '../../lib/store'
import { useMedia } from '../../lib/use_media'
import { Button, Select } from '../controls'
import { Covered } from '../covered'
import { Grid, Inset, Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'
import { Author, FieldValue } from './records_fields'

type Props = {
  collection: Collection
  records: AppRecord[]
  hints: ReturnType<typeof viewHints>
  open: (record: AppRecord) => void
}

function Open({ row, open }: { row: AppRecord; open: Props['open'] }) {
  return (
    <Button size="md" label={notAName(`Open record ${row.id}`)} onClick={() => open(row)}>
      Open
    </Button>
  )
}

export function RecordTable({ collection, records, hints, open }: Props) {
  const phone = useMedia('(width < 600px)')
  const mask = useMask()
  const [order, setOrder] = useState<{ field: string; descending: boolean }>()
  const fields = visibleFields(collection, records)
  const preferred = hints.columns?.flatMap(column => {
    const field = fields.find(f => f.name === column.field)
    return !field || (column.hide && phone)
      ? []
      : [{ ...field, label: column.label || field.label }]
  })
  const columns = preferred?.length ? preferred : fields
  const sort = fields.find(f => f.name === order?.field)
  const rows = !sort
    ? records
    : [...records].sort(
        (a, b) => compareValues(valueOf(a, sort), valueOf(b, sort)) * (order?.descending ? -1 : 1)
      )
  if (phone)
    return (
      <Stack as="ul" gap="sm" aria-label={mask(labelOf(collection))}>
        {rows.map(row => (
          <Surface as="li" key={row.id} pad="md" gap="sm" tone="base" border>
            <Row gap="sm" justify="between">
              <strong className="line-clamp-2 wrap-anywhere">
                <Masked text={recordTitle(collection, row)} />
              </strong>
              <Open row={row} open={open} />
            </Row>
            {columns.map(field => (
              <Stack key={field.name} gap="3xs">
                <span className="text-xs text-on-surface-variant">
                  <Masked text={labelOf(field)} />
                </span>
                <FieldValue field={field} value={valueOf(row, field)} />
              </Stack>
            ))}
            <p>
              By <Author author={row.author} />
            </p>
          </Surface>
        ))}
      </Stack>
    )
  return (
    <div
      className="max-w-full overflow-x-auto"
      role="region"
      tabIndex={0}
      aria-label="Record table"
    >
      <table className="w-full text-left text-sm">
        <caption className="text-left text-xs text-on-surface-variant">
          Sort records on this page
        </caption>
        <thead>
          <tr>
            <th scope="col">Record</th>
            {columns.map(field => {
              const active = sort?.name === field.name
              return (
                <th
                  key={field.name}
                  scope="col"
                  aria-sort={active ? (order?.descending ? 'descending' : 'ascending') : undefined}
                >
                  <Button
                    size="md"
                    onClick={() =>
                      setOrder({ field: field.name, descending: active && !order?.descending })
                    }
                  >
                    {mask(labelOf(field))}{' '}
                    {active && <span aria-hidden>{order?.descending ? '↓' : '↑'}</span>}
                  </Button>
                </th>
              )
            })}
            <th scope="col">Author</th>
            <th scope="col">Updated</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-outline-variant">
          {rows.map(row => (
            <tr key={row.id}>
              <th scope="row">
                <Open row={row} open={open} />
              </th>
              {columns.map(field => (
                <td key={field.name}>
                  <Inset pad="sm" place="min-w-24 max-w-72">
                    <div className="line-clamp-3 wrap-anywhere">
                      <FieldValue field={field} value={valueOf(row, field)} />
                    </div>
                  </Inset>
                </td>
              ))}
              <td>
                <Inset pad="sm">
                  <Author author={row.author} />
                </Inset>
              </td>
              <td>{new Date(row.updated_at).toLocaleString()}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}

export function RecordBoard({
  collection,
  records,
  hints,
  open,
  move,
}: Props & {
  move: (record: AppRecord, field: Field, column: string) => void
}) {
  const mask = useMask()
  const phone = useMedia('(width < 600px)')
  const [column, setColumn] = useState<string>()
  const choices = visibleFields(collection, records).filter(f => f.type === 'choice' && !f.multiple)
  const field = choices.find(f => f.name === hints.board) ?? choices[0]
  if (!field) return <p>A board needs a single-choice field.</p>
  const groups = recordGroups(records, field)
  const columns = Array.from(new Set([...(field.choices ?? []), ...groups.keys()]))
  const current =
    column != null && columns.includes(column)
      ? column
      : (columns.find(key => groups.has(key)) ?? columns[0])
  return (
    <Stack gap="md">
      {phone && (
        <Select label="Board column" fill value={current} onChange={e => setColumn(e.target.value)}>
          {columns.map(name => (
            <option key={name} value={name}>
              {mask(name || 'Unassigned')} ({groups.get(name)?.length ?? 0})
            </option>
          ))}
        </Select>
      )}
      <Grid cols={phone ? 1 : 'cards'} align="start" gap="md">
        {columns
          .filter(name => !phone || current === name)
          .map(name => (
            <Surface as="section" key={name} pad="sm" gap="sm" tone="high">
              <h4 className="font-medium wrap-anywhere">
                <Masked text={name || 'Unassigned'} /> · {groups.get(name)?.length ?? 0}
              </h4>
              {groups.get(name)?.map(row => (
                <Surface as="article" pad="md" key={row.id} gap="sm" tone="base" border>
                  <strong className="line-clamp-3 wrap-anywhere">
                    <Masked text={recordTitle(collection, row)} />
                  </strong>
                  <Row gap="xs" justify="between" wrap>
                    <Author author={row.author} />
                    <Open row={row} open={open} />
                  </Row>
                  {canEdit(collection, field) && (name || !masked(collection, field.name)) && (
                    <Select
                      label="Move to column"
                      value={name}
                      fill
                      onChange={e => move(row, field, e.target.value)}
                    >
                      {!name && (
                        <option value="" disabled>
                          Unassigned
                        </option>
                      )}
                      {field.choices?.map(option => (
                        <option key={option} value={option}>
                          {mask(option)}
                        </option>
                      ))}
                    </Select>
                  )}
                </Surface>
              ))}
            </Surface>
          ))}
      </Grid>
    </Stack>
  )
}

export function RecordCalendar({ collection, records, hints, open }: Props) {
  const times = visibleFields(collection, records).filter(f => f.type === 'time')
  const [selected, setSelected] = useState(hints.start)
  const mask = useMask()
  const field = times.find(f => f.name === selected) ?? times[0]
  const end = field?.name === hints.start ? times.find(f => f.name === hints.end) : undefined
  if (!field) return <p>A calendar needs a date and time field.</p>
  const sorted = [...records].sort((a, b) => compareValues(valueOf(a, field), valueOf(b, field)))
  const days = new Map<string, AppRecord[]>()
  for (const row of sorted) {
    const value = valueOf(row, field)
    const date =
      typeof value === 'number'
        ? new Date(value).toLocaleDateString(undefined, { dateStyle: 'full' })
        : 'Unscheduled'
    const rows = days.get(date) ?? []
    rows.push(row)
    days.set(date, rows)
  }
  return (
    <Stack gap="md" as="section" aria-label="Calendar agenda">
      {times.length > 1 && (
        <Select
          label="Calendar date"
          fill
          value={field.name}
          onChange={e => setSelected(e.target.value)}
        >
          {times.map(f => (
            <option key={f.name} value={f.name}>
              {mask(labelOf(f))}
            </option>
          ))}
        </Select>
      )}
      {Array.from(days, ([day, items]) => (
        <Surface key={day} pad="md" gap="sm" tone="base" border>
          <h4 className="font-medium">{day}</h4>
          <Stack as="ol" gap="xs" aria-label={day} divided>
            {items.map(row => {
              const value = valueOf(row, field)
              const until = end && valueOf(row, end)
              return (
                <Row key={row.id} as="li" gap="sm" wrap>
                  {typeof value === 'number' && (
                    <time
                      className="text-primary"
                      dateTime={new Date(value).toISOString()}
                      aria-label={new Date(value).toLocaleString()}
                    >
                      {new Date(value).toLocaleTimeString(undefined, { timeStyle: 'short' })}
                    </time>
                  )}
                  {typeof until === 'number' && (
                    <time dateTime={new Date(until).toISOString()}>
                      until {new Date(until).toLocaleString()}
                    </time>
                  )}
                  <span className="min-w-0 flex-1 wrap-anywhere">
                    <Masked text={recordTitle(collection, row, hints.title)} />
                  </span>
                  <Open row={row} open={open} />
                </Row>
              )
            })}
          </Stack>
        </Surface>
      ))}
    </Stack>
  )
}

export function RecordChart({ collection, records, hints }: Props) {
  const mask = useMask()
  const [x, setX] = useState(hints.x)
  const [y, setY] = useState(hints.y)
  const fields = visibleFields(collection, records).filter(f =>
    ['text', 'choice', 'bool', 'number', 'time', 'role'].includes(f.type)
  )
  const group = fields.find(f => f.name === x) ?? fields.find(f => f.type === 'choice') ?? fields[0]
  const numbers = fields.filter(f => f.type === 'number')
  const measure = numbers.find(f => f.name === y)
  if (!group) return <p>A chart needs a category, number or text field.</p>
  const points = chartValues(records, group, measure)
  const maximum = Math.max(...points.map(p => Math.abs(p.total))) || 1
  const signed = points.some(p => p.total < 0)
  const title = measure ? 'Sum of ' + mask(labelOf(measure)) : 'Record count'
  return (
    <Stack gap="md" as="figure">
      <Row gap="md" wrap align="end">
        <Select label="Group by" value={group.name} onChange={e => setX(e.target.value)}>
          {fields.map(f => (
            <option key={f.name} value={f.name}>
              {mask(labelOf(f))}
            </option>
          ))}
        </Select>
        {numbers.length > 0 && (
          <Select label="Measure" value={measure?.name ?? ''} onChange={e => setY(e.target.value)}>
            <option value="">Record count</option>
            {numbers.map(f => (
              <option key={f.name} value={f.name}>
                Sum of {mask(labelOf(f))}
              </option>
            ))}
          </Select>
        )}
      </Row>
      <figcaption>
        {title} by {mask(labelOf(group))} on this page
      </figcaption>
      {!points.length && <p>No values on this page.</p>}
      <Stack as="ul" gap="sm" aria-label={title}>
        {points.map(({ name, total }) => (
          <Stack as="li" key={name} gap="xs">
            <Row gap="sm" justify="between">
              <Covered what="value" on={group.type === 'role'} look="wrap-anywhere">
                <Masked text={name} />
              </Covered>
              <strong>{total.toLocaleString()}</strong>
            </Row>
            <div
              aria-hidden
              className="relative h-3 overflow-hidden rounded-full bg-surface-container-highest"
            >
              <div
                className={total < 0 ? 'absolute h-full bg-tertiary' : 'absolute h-full bg-primary'}
                style={{
                  width: (Math.abs(total) / maximum) * (signed ? 50 : 100) + '%',
                  left: total < 0 ? undefined : signed ? '50%' : 0,
                  right: total < 0 ? '50%' : undefined,
                }}
              />
            </div>
          </Stack>
        ))}
      </Stack>
      <details>
        <summary className="min-h-11 cursor-pointer text-primary">Chart data table</summary>
        <table className="w-full text-left">
          <thead>
            <tr>
              <th scope="col">{mask(labelOf(group))}</th>
              <th scope="col">{title}</th>
            </tr>
          </thead>
          <tbody>
            {points.map(({ name, total }) => (
              <tr key={name}>
                <th scope="row" className="wrap-anywhere">
                  <Masked text={name} />
                </th>
                <td>{total}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </Stack>
  )
}
