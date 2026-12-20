'use client'

import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from 'react'
import { Ban, Check, CircleAlert, Copy, Info, Redo2, Trash2, Undo2 } from 'lucide-react'
import { actionById, isAvailable } from '../../lib/actions/registry'
import { ctxFor } from '../../lib/actions/ctx'
import type { Target } from '../../lib/actions/types'
import { memberState } from '../../lib/selectors'
import type { RChatState } from '../../lib/store_types'
import { AccountProvider, useAccount } from '../../lib/client/react'
import { DAY_CHOICES, MAX_MAX, MAX_MIN } from '../../lib/command_log/retention'
import { CommandLog, type LogFormat, type LogSnapshot } from '../../lib/command_log/session'
import type { LogEntry } from '../../lib/command_log/types'
import {
  argumentsOf,
  byDay,
  copyEntry,
  filters,
  matchEntries,
  result,
  via,
  type Filter,
} from '../../lib/command_log/view'
import { accountLabel, labelWith, personCalled } from '../../lib/names'
import { client } from '../../lib/client/client'
import { HIDDEN } from '../../lib/command_log/redact'
import { openPalette, openPaletteAt } from '../../lib/palette_store'
import { sharing } from '../../lib/platform'
import { longPress, useMedia } from '../context_menu'
import { Button, ListRow } from '../controls'
import { Inset, Row, Stack } from '../layout'
import { Loaded, useSource } from '../loaded'
import { Name, NameInput, NameSelect, useNameLabels } from '../name'
import { SettingNotes, SettingRow, SettingSwitch } from '../settings_fields'
import { PageGroups } from '../settings_page'
import { Chips, Dialog, FieldError, Sheet, fieldCls, useEscape } from '../ui'

const PAGE = 50
const outcomeIcon = { ok: Check, info: Info, error: CircleAlert, cancelled: Ban }
const days = DAY_CHOICES.map(value => ({ value, label: value + ' days' }))
const shortTime = new Intl.DateTimeFormat(undefined, { timeStyle: 'short' })
const fullTime = new Intl.DateTimeFormat(undefined, { timeStyle: 'medium' })

function PrivateText({ text }: { text: string }) {
  return <Name of={personCalled(text, null, false)} look="break-words" />
}

// An old label alone never selects a target. Resolve current objects in this
// account and let the registry check availability again before prompting.
function targetFor(state: RChatState, entry: LogEntry): Target | undefined {
  const target = entry.target
  if (!target || entry.via === 'server') return { kind: 'none' }
  const ref = target.ref
  if (target.kind === 'message' && ref?.message) {
    for (const [list, rows] of Object.entries(state.messages)) {
      const message = rows.find(m => m.id === ref.message)
      if (message) return { kind: 'message', message, list }
    }
  }
  if (target.kind === 'dm' && ref?.dm) {
    const dm = state.dms.find(d => d.id === ref.dm)
    if (dm) return { kind: 'dm', dm, where: 'sidebar' }
  }
  const server = ref?.server
  if (!server || !state.servers[server]) return
  if (target.kind === 'channel') {
    const channel = state.servers[server].channels.find(c => c.id === ref?.channel)
    if (channel) return { kind: 'channel', server, channel }
  }
  if (target.kind === 'member') {
    const user = memberState(state, server, target.label)
    if (user) return { kind: 'member', server, user, where: 'palette' }
  }
}

function Again({ entry, close }: { entry: LogEntry; close: () => void }) {
  const owner = useAccount()
  if (entry.via === 'api' || entry.via === 'notice' || entry.via === 'button') return null
  const state = owner.store.getState()
  const target = targetFor(state, entry)
  const ctx = ctxFor(state, target ?? { kind: 'none' }, 'palette', owner)
  const action = actionById(entry.action, ctx)
  if (action?.secret) return null
  return (
    <Button
      icon={Redo2}
      onClick={() => {
        if (owner.lifetime.sessionMark() !== ctx.mark) return
        close()
        // Re-resolve by name on stale targets. Never execute a previous run implicitly.
        if (!target || !action || !isAvailable(action, ctx) || entry.actor.identity)
          return openPalette('> ' + entry.title, owner)
        const initial = Object.fromEntries(
          (entry.args ?? []).filter(a => a.value !== HIDDEN).map(a => [a.name, a.value])
        )
        openPaletteAt(action.id, ctx.target, owner, initial)
      }}
    >
      Run again
    </Button>
  )
}

type Run = (job: () => Promise<void>, success: string) => void

function EntryActions({
  entry,
  log,
  run,
  close,
  onDelete,
}: {
  entry: LogEntry
  log: CommandLog
  run: Run
  close: () => void
  onDelete: () => void
}) {
  const owner = useAccount()
  return (
    <Row gap="sm" wrap>
      <Again entry={entry} close={close} />
      {entry.undo === 'available' && (
        <Button icon={Undo2} onClick={() => run(() => log.undo(entry.id), 'Undone')}>
          Undo
        </Button>
      )}
      <Button
        icon={Copy}
        onClick={() =>
          run(async () => {
            if (!log.active() || !(await sharing(owner).copyText(copyEntry(entry))))
              throw new Error('Copy failed')
          }, 'Copied')
        }
      >
        Copy
      </Button>
      <Button icon={Trash2} variant="danger" onClick={onDelete}>
        Delete
      </Button>
    </Row>
  )
}

function EntrySheet({ close, children }: { close: () => void; children: ReactNode }) {
  const narrow = useMedia('(max-width: 767px)')
  useEscape(close)
  return (
    <Sheet sheet={narrow} onClose={close} aria-label="Command actions">
      <Inset pad="lg">{children}</Inset>
    </Sheet>
  )
}

export function CommandEntry({
  entry,
  expanded,
  toggle,
  showActions,
  children,
}: {
  entry: LogEntry
  expanded: boolean
  toggle: () => void
  showActions: () => void
  children?: ReactNode
}) {
  const details = useId()
  const args = argumentsOf(entry)
  const kept = entry.args
    ?.filter(arg => arg.value !== HIDDEN)
    .map(arg => arg.value)
    .join(', ')
  const title =
    entry.via === 'server' || entry.via === 'api' ? <PrivateText text={entry.title} /> : entry.title
  return (
    <Stack gap="none">
      <ListRow
        {...longPress(showActions)}
        aria-expanded={expanded}
        aria-controls={expanded ? details : undefined}
        icon={outcomeIcon[entry.outcome]}
        label={
          <>
            {title}
            {entry.target && (
              <>
                {' '}
                · <PrivateText text={entry.target.label} />
              </>
            )}
          </>
        }
        description={
          <Row as="span" gap="sm" wrap>
            <span className={entry.outcome === 'error' ? 'text-error' : ''}>
              {result[entry.outcome]}
            </span>
            {kept && <PrivateText text={kept} />}
            {entry.actor.identity && <span>P2P</span>}
            {entry.undo === 'available' && <span>Undo available</span>}
          </Row>
        }
        trailing={
          <time
            className="shrink-0 text-xs tabular-nums"
            dateTime={new Date(entry.at).toISOString()}
          >
            {shortTime.format(entry.at)}
          </time>
        }
        onClick={toggle}
        onKeyDown={event => {
          if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
            event.preventDefault()
            showActions()
          }
        }}
      />
      {expanded && (
        <SettingNotes>
          <Stack id={details} gap="sm" text="sm">
            <p className="text-xs text-on-surface-variant">
              {via[entry.via]} · {fullTime.format(entry.at)}
              {entry.ms !== undefined && ' · ' + entry.ms + ' ms'}
              {entry.undo === 'used' && ' · Undone'}
            </p>
            {args && (
              <p>
                <PrivateText text={args} />
              </p>
            )}
            {entry.text && (
              <p>
                <PrivateText text={entry.text} />
              </p>
            )}
            {children}
          </Stack>
        </SettingNotes>
      )}
    </Stack>
  )
}

function History({ log, data, close }: { log: CommandLog; data: LogSnapshot; close: () => void }) {
  const { entries, prefs } = data
  const account = useAccount()
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<Filter>('all')
  const [expanded, setExpanded] = useState<string | null>(null)
  const [sheet, setSheet] = useState<string | null>(null)
  const [clearing, setClearing] = useState(false)
  const [limit, setLimit] = useState(PAGE)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState<string | null>(null)
  const search = useRef<HTMLInputElement>(null)
  const max = useId()
  const matches = useMemo(() => matchEntries(entries, filter, query), [entries, filter, query])
  const groups = byDay(matches.slice(0, limit), account.time.now())
  const selected = sheet && entries.find(e => e.id === sheet)
  const run: Run = (job, success) => {
    if (!log.active()) return
    setSheet(null)
    setError(null)
    setNotice('')
    void job().then(
      () => {
        if (log.active()) setNotice(success)
      },
      () => {
        if (log.active()) setError('Could not finish that action. Try again.')
      }
    )
  }
  const save = (format: LogFormat) =>
    run(async () => {
      const file = await log.export(format)
      if (
        !log.active() ||
        !sharing(account, log.active).saveFile(file.filename, file.text, file.mime)
      )
        throw new Error('Could not save the log')
    }, 'Export prepared')
  const actions = (entry: LogEntry) => (
    <EntryActions
      entry={entry}
      close={close}
      log={log}
      run={run}
      onDelete={() => {
        search.current?.focus({ preventScroll: true })
        run(() => log.delete(entry.id), 'Entry deleted')
      }}
    />
  )
  const reset = () => {
    setLimit(PAGE)
    setExpanded(null)
  }
  return (
    <>
      <PageGroups
        groups={[
          {
            label: 'On this device',
            body: (
              <>
                <SettingRow
                  title={<Name of={accountLabel(log.account)} />}
                  line={
                    data.durable
                      ? 'Commands you ran and replies only you saw.'
                      : 'Not kept in this browser mode. History lasts until you close the page.'
                  }
                />
                {data.failed && (
                  <SettingNotes>
                    <p role="alert" className="text-sm text-error">
                      Some changes could not be saved.
                    </p>
                  </SettingNotes>
                )}
                <SettingSwitch
                  label="Pause logging"
                  value={!prefs.on}
                  onChange={paused =>
                    run(
                      () => log.setPreferences({ on: !paused }),
                      paused ? 'Logging paused' : 'Logging resumed'
                    )
                  }
                />
                <SettingRow
                  title="Keep entries for"
                  control={
                    <Chips
                      label="Keep entries for"
                      value={prefs.days}
                      options={days}
                      onChange={days =>
                        run(() => log.setPreferences({ days }), 'Retention updated')
                      }
                    />
                  }
                />
                <SettingRow
                  title="Maximum entries"
                  htmlFor={max}
                  line="Older entries are deleted when you lower either limit."
                  control={
                    <input
                      id={max}
                      type="number"
                      inputMode="numeric"
                      min={MAX_MIN}
                      max={MAX_MAX}
                      key={prefs.max}
                      defaultValue={prefs.max}
                      className={fieldCls}
                      onBlur={e => {
                        const value = e.target.valueAsNumber
                        if (!e.target.validity.valid || !Number.isInteger(value)) {
                          e.target.value = String(prefs.max)
                          setError('Enter a whole number from ' + MAX_MIN + ' to ' + MAX_MAX + '.')
                        } else if (value !== prefs.max)
                          run(() => log.setPreferences({ max: value }), 'Retention updated')
                      }}
                    />
                  }
                />
                {data.durable && (
                  <SettingSwitch
                    label="Keep after signing out"
                    value={prefs.keep_after_sign_out}
                    onChange={keep =>
                      run(
                        () => log.setPreferences({ keep_after_sign_out: keep }),
                        'Sign-out setting saved'
                      )
                    }
                  />
                )}
                <SettingNotes>
                  <Row gap="sm" wrap>
                    <Button disabled={!entries.length} onClick={() => save('json')}>
                      Export JSON
                    </Button>
                    <Button disabled={!entries.length} onClick={() => save('csv')}>
                      Export CSV
                    </Button>
                    <Button
                      variant="danger"
                      disabled={!entries.length}
                      onClick={() => setClearing(true)}
                    >
                      Clear all
                    </Button>
                  </Row>
                  <FieldError message={error} />
                  {notice && (
                    <p role="status" className="text-xs text-on-surface-variant">
                      {notice}
                    </p>
                  )}
                </SettingNotes>
              </>
            ),
          },
          {
            label: 'History',
            body: (
              <Stack gap="md">
                <SettingNotes>
                  <NameInput
                    ref={search}
                    type="search"
                    value={query}
                    maxLength={200}
                    autoComplete="off"
                    aria-label="Search the command log"
                    placeholder="Search the log"
                    onChange={e => {
                      setQuery(e.target.value)
                      reset()
                    }}
                  />
                  <Chips
                    label="Show entries"
                    value={filter}
                    options={filters}
                    onChange={value => {
                      setFilter(value)
                      reset()
                    }}
                  />
                </SettingNotes>
                {groups.map(([day, rows]) => (
                  <Stack as="section" key={day} gap="none">
                    <SettingNotes>
                      <h3 className="text-sm font-medium text-on-surface-variant">{day}</h3>
                    </SettingNotes>
                    <Stack as="ul" gap="none">
                      {rows.map(entry => (
                        <li key={entry.id}>
                          <CommandEntry
                            entry={entry}
                            expanded={expanded === entry.id}
                            toggle={() => setExpanded(expanded === entry.id ? null : entry.id)}
                            showActions={() => setSheet(entry.id)}
                          >
                            {actions(entry)}
                          </CommandEntry>
                        </li>
                      ))}
                    </Stack>
                  </Stack>
                ))}
                {matches.length === 0 && (
                  <SettingNotes>
                    <p className="text-sm text-on-surface-variant">
                      {entries.length ? 'No matching entries.' : 'No commands recorded.'}
                    </p>
                  </SettingNotes>
                )}
                {matches.length > limit && (
                  <Button place="self-start" onClick={() => setLimit(limit + PAGE)}>
                    Load older
                  </Button>
                )}
              </Stack>
            ),
          },
        ]}
      />
      {selected && <EntrySheet close={() => setSheet(null)}>{actions(selected)}</EntrySheet>}
      {clearing && (
        <Dialog title="Clear command log?" layer="confirm" onClose={() => setClearing(false)}>
          <Stack gap="lg">
            <p className="text-sm text-on-surface-variant">
              Delete all entries for <Name of={accountLabel(log.account)} /> on this device?
            </p>
            <Row gap="sm" justify="end" wrap>
              <Button autoFocus onClick={() => setClearing(false)}>
                Cancel
              </Button>
              <Button
                variant="filled-danger"
                onClick={() => {
                  setClearing(false)
                  run(log.clear, 'Command log cleared')
                }}
              >
                Clear all
              </Button>
            </Row>
          </Stack>
        </Dialog>
      )}
    </>
  )
}

function AccountLog({ log, close }: { log: CommandLog; close: () => void }) {
  const active = useSyncExternalStore(log.subscribe, log.active, log.active)
  const [load, source] = useSource(log.read, [log])
  useEffect(
    () =>
      log.subscribe(() => {
        if (log.active()) source.refresh()
      }),
    [log, source]
  )
  if (!active) return <p role="status">This account signed out.</p>
  return (
    <Loaded load={load} what="the command log">
      {data => <History data={data} log={log} close={close} />}
    </Loaded>
  )
}

export function CommandLogSettings() {
  const owner = useAccount()
  const accounts = useSyncExternalStore(client.subscribe, client.live, client.live)
  const close = () => owner.store.getState().closeDialog()
  const say = useNameLabels()
  const [chosen, setChosen] = useState(owner)
  const ready = accounts.filter(a => CommandLog.current(a))
  const log = ready.includes(chosen) && CommandLog.current(chosen)
  return (
    <Stack gap="lg">
      {(ready.length > 1 || (!log && ready.length > 0)) && (
        <Stack as="label" gap="2xs">
          <span className="text-sm text-on-surface-variant">Account</span>
          <NameSelect
            value={log ? chosen.renderKey : ''}
            onChange={event => {
              const next = ready.find(a => String(a.renderKey) === event.target.value)
              if (next) setChosen(next)
            }}
          >
            {!log && (
              <option value="" disabled>
                Choose an account
              </option>
            )}
            {ready.map((a, i) => (
              <option key={a.renderKey} value={a.renderKey}>
                {say.line(labelWith`Account ${i + 1}`, () => say(accountLabel(a.id)))}
              </option>
            ))}
          </NameSelect>
        </Stack>
      )}
      {log ? (
        <AccountProvider session={chosen} key={chosen.renderKey}>
          <AccountLog log={log} close={close} />
        </AccountProvider>
      ) : (
        <p role="status">No command log is open for this account.</p>
      )}
    </Stack>
  )
}
