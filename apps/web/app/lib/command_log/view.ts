import type { LogEntry, LogOutcome, LogVia } from './types'

export const filters = [
  { value: 'all', label: 'All' },
  { value: 'error', label: 'Errors' },
  { value: 'reply', label: 'Replies' },
  { value: 'notice', label: 'Notices' },
] as const

export type Filter = (typeof filters)[number]['value']

export const result: Record<LogOutcome, string> = {
  ok: 'Done',
  error: 'Failed',
  info: 'Info',
  cancelled: 'Cancelled',
}
export const via: Record<LogVia, string> = {
  palette: 'Palette',
  menu: 'Menu',
  key: 'Shortcut',
  bar: 'Toolbar',
  button: 'Button',
  server: 'Server command',
  notice: 'Notice',
  api: 'API console',
}

export const argumentsOf = (entry: LogEntry) =>
  entry.args?.map(arg => arg.name + ' = ' + arg.value).join(', ') ?? ''

export const copyEntry = (entry: LogEntry) =>
  [
    new Date(entry.at).toISOString(),
    via[entry.via],
    entry.title,
    entry.target?.label,
    argumentsOf(entry),
    result[entry.outcome],
    entry.text,
  ]
    .filter(Boolean)
    .join('\n')

const accepts = (filter: Filter, entry: LogEntry) => {
  switch (filter) {
    case 'all':
      return true
    case 'error':
      return entry.outcome === 'error'
    case 'reply':
      return entry.via === 'server' || entry.via === 'button'
    case 'notice':
      return entry.via === 'notice'
  }
}

export function matchEntries(entries: LogEntry[], filter: Filter, search: string) {
  const q = search.trim().toLowerCase()
  return entries.filter(
    entry =>
      accepts(filter, entry) &&
      (!q ||
        [
          entry.title,
          entry.target?.label,
          argumentsOf(entry),
          entry.text,
          via[entry.via],
          result[entry.outcome],
        ].some(text => text?.toLowerCase().includes(q)))
  )
}

export function byDay(entries: LogEntry[], now: number) {
  const today = new Date(now)
  const yesterday = new Date(now)
  yesterday.setDate(today.getDate() - 1)
  const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })
  const days = new Map<string, LogEntry[]>()
  for (const entry of entries) {
    const d = new Date(entry.at)
    const label =
      d.toDateString() === today.toDateString()
        ? 'Today'
        : d.toDateString() === yesterday.toDateString()
          ? 'Yesterday'
          : date.format(d)
    const rows = days.get(label) ?? []
    rows.push(entry)
    days.set(label, rows)
  }
  return [...days]
}
