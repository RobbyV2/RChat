'use client'
import { tooltipText } from '../lib/controls'

import { useContext, useEffect, useMemo, useState, type ReactNode } from 'react'
import {
  AppWindow,
  ChevronDown,
  Flag,
  Gift,
  Hash,
  KeyRound,
  MessageSquare,
  Rss,
  ScrollText,
  Server,
  Shield,
  Users,
  Webhook,
  type LucideIcon,
} from 'lucide-react'
import { NO_FILTERS, type AuditFilters, type AuditGroup } from '../lib/audit'
import { automationsOf } from '../lib/place/automations'
import { featureAt, isUnsupported } from '../lib/place/feature'
import {
  modlog as modlogFeature,
  type LogEntry,
  type LogValue,
  type Modlog,
} from '../lib/place/modlog'
import { isHosted, type HostedServer, type P2pRoom } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { time } from '../lib/platform/time'
import { useStable } from '../lib/stable_key'
import { fullTimeOf, relativeTime } from '../lib/timestamps'
import { AuditFilterBar } from './audit_log'
import { SettingsSectionVisible } from './settings_section_visible'
import { CardButton, Select } from './controls'
import { Covered } from './covered'
import { Grid, Inset, Row, Stack, Surface } from './layout'
import { Loaded, More } from './loaded'
import { Name } from './name'
import { MemberAvatar } from './p2p/p2p_badge'
import { Masked } from './ui'
import { usePermissionRules } from './use_permission_rules'

const ICONS: Record<AuditGroup, LucideIcon> = {
  member: Users,
  role: Shield,
  channel: Hash,
  server: Server,
  access: KeyRound,
  message: MessageSquare,
  webhook: Webhook,
  follow: Rss,
  giveaway: Gift,
  report: Flag,
  app: AppWindow,
}

function Value({ value }: { value: LogValue }) {
  return 'name' in value ? (
    <Name of={value.name} />
  ) : (
    <Covered what="value" on={value.covered}>
      {value.text}
    </Covered>
  )
}

function Swatch({ color }: { color: string | null }) {
  if (!color) return null
  return (
    <>
      <span
        className="inline-block size-3 rounded-full edge-outline-variant align-middle"
        style={{ backgroundColor: color }}
      />{' '}
    </>
  )
}

// One line of a log: who did what to whom and when; its changes and facts open under it.
export function LogRow({ entry }: { entry: LogEntry }) {
  const [open, setOpen] = useState(false)
  const Icon = entry.group ? ICONS[entry.group] : ScrollText
  const expandable =
    !entry.hidden && (entry.changes.length > 0 || entry.facts.length > 0 || entry.reason !== null)
  const body = (
    <>
      {entry.actor ? (
        <span className="shrink-0">
          <MemberAvatar members={entry.actor.of} ik={entry.actor.ik} size={24} />
        </span>
      ) : (
        <Surface as="span" pad="xs" tone="secondary" radius="full" place="shrink-0">
          <Icon size={16} aria-hidden />
        </Surface>
      )}
      <Stack as="span" gap="none" place="flex-1">
        <span className="block text-sm break-words text-on-surface">
          {entry.parts.map((p, i) =>
            'name' in p ? (
              <span key={i} className="font-medium">
                {typeof p.name === 'string' ? (
                  p.name
                ) : (
                  <Name of={p.name} withUsername={p.withUsername} />
                )}
              </span>
            ) : (
              <span key={i}>{p.text}</span>
            )
          )}
        </span>
        <span
          className="block text-xs text-on-surface-variant"
          {...tooltipText(fullTimeOf(entry.at / 1000))}
        >
          {relativeTime(entry.at, time().now())}
          {entry.hidden && ' · Details hidden'}
          {entry.undone && ' · Not in force'}
        </span>
      </Stack>
    </>
  )
  return (
    <li data-log-entry className="rounded-xl hover:bg-surface-container-highest">
      {expandable ? (
        <CardButton
          onClick={() => setOpen(o => !o)}
          title={open ? 'Hide details' : 'Show details'}
          pad="sm"
          open={open}
          place="w-full"
        >
          {body}
          <ChevronDown
            size={16}
            aria-hidden
            className={`shrink-0 text-on-surface-variant transition-transform ${open ? 'rotate-180' : ''}`}
          />
        </CardButton>
      ) : (
        <Surface tone="plain" pad="sm">
          <Row gap="md" align="start">
            {body}
          </Row>
        </Surface>
      )}
      {open && expandable && (
        <Inset pad="sm">
          <Surface tone="base" radius="md" pad="sm">
            <Grid as="dl" cols="pair" gap="md" lineGap="2xs" text="xs">
              {entry.reason && (
                <div className="contents">
                  <dt className="text-on-surface-variant">Reason</dt>
                  <dd className="break-words text-on-surface">
                    <Masked text={entry.reason.text} own={entry.reason.own} />
                  </dd>
                </div>
              )}
              {entry.changes.map((c, i) => (
                <div key={`c${i}`} className="contents">
                  <dt className="text-on-surface-variant">{c.label}</dt>
                  <dd className="break-words text-on-surface">
                    {c.before !== null && (
                      <>
                        <Swatch color={c.colors?.[0] ?? null} />
                        <span className="text-on-surface-variant line-through decoration-on-surface-variant/60">
                          <Value value={c.before} />
                        </span>
                        {c.after !== null && <span className="text-on-surface-variant"> → </span>}
                      </>
                    )}
                    {c.after !== null && (
                      <span>
                        <Swatch color={c.colors?.[1] ?? null} />
                        <Value value={c.after} />
                      </span>
                    )}
                  </dd>
                </div>
              ))}
              {entry.facts.map(f => (
                <div key={f.label} className="contents">
                  <dt className="text-on-surface-variant">{f.label}</dt>
                  <dd className="break-words text-on-surface">
                    <Value value={f.value} />
                  </dd>
                </div>
              ))}
            </Grid>
          </Surface>
        </Inset>
      )}
    </li>
  )
}

function Entries({
  log,
  filters,
  filtered,
}: {
  log: Modlog
  filters: AuditFilters
  filtered: boolean
}) {
  const { end } = useLive(log.state)
  const source = useMemo(() => log.entries(filters), [log, filters])
  const load = useLive(source)
  return (
    <Loaded
      load={load}
      what="the log"
      empty={
        <Surface tone="plain" pad="md">
          <p className="text-center text-sm text-on-surface-variant">
            {filtered ? 'Nothing matches these filters.' : 'Nothing has been logged yet.'}
          </p>
        </Surface>
      }
    >
      {found => (
        <>
          <Stack as="ul" aria-label="Moderation log" gap="3xs">
            {found.items.map(e => (
              <LogRow key={e.key} entry={e} />
            ))}
          </Stack>
          <More pages={found} auto />
          {end && found.more === null && !found.loadingMore && found.refusal === null && (
            <p className="text-center text-xs text-on-surface-variant">{end}</p>
          )}
        </>
      )}
    </Loaded>
  )
}

// Picks the automation whose acts the log shows, for those who manage automations.
function AutomationFilter({
  place,
  value,
  onChange,
}: {
  place: HostedServer
  value: AuditFilters
  onChange: (next: AuditFilters) => void
}) {
  const at = automationsOf(place)
  const manages = useLive(at.manages)
  const [list, setList] = useState<{ id: string; name: string }[]>([])
  useEffect(() => {
    if (!manages) return
    let live = true
    at.source.list().then(
      s => live && setList(s.automations.map(a => ({ id: a.id, name: a.name }))),
      () => live && setList([])
    )
    return () => {
      live = false
    }
  }, [at, manages])
  if (!manages || list.length === 0) return null
  return (
    <label className="col-span-2 sm:col-span-1">
      <span className="sr-only">Automation</span>
      <Select
        value={value.automation}
        onChange={e => onChange({ ...value, automation: e.target.value })}
        title="Only what this automation did"
        label="Automation"
        labelShown={false}
        fill
      >
        <option value="">Any automation or member</option>
        {list.map(a => (
          <option key={a.id} value={a.id}>
            {a.name || 'Automation'}
          </option>
        ))}
      </Select>
    </label>
  )
}

function Body({ place, log }: { place: HostedServer | P2pRoom; log: Modlog }) {
  const visible = useContext(SettingsSectionVisible)
  const ready = usePermissionRules()
  const state = useLive(log.state)
  const [raw, setRaw] = useState<AuditFilters>(NO_FILTERS)
  const filters = useStable(raw)
  if (!ready || !state.ready) return null
  const filtered = Object.values(filters).some(v => v !== '')
  let bar: ReactNode = null
  if (state.filters && isHosted(place))
    bar = (
      <AuditFilterBar
        server={place.server}
        value={raw}
        onChange={setRaw}
        automations={<AutomationFilter place={place} value={raw} onChange={setRaw} />}
      />
    )
  return (
    <Stack data-modlog gap="md">
      {bar}
      {visible && <Entries log={log} filters={filters} filtered={filtered} />}
    </Stack>
  )
}

// The log of a server or a room in its settings, with filters where the place takes them.
export function ModerationLogSection({ place }: { place: HostedServer | P2pRoom }) {
  const here = featureAt(modlogFeature, place)
  return isUnsupported(here) ? null : <Body place={place} log={here} />
}
