'use client'

import {
  Ban,
  CircleCheck,
  CircleHelp,
  CirclePause,
  ClockAlert,
  KeyRound,
  OctagonPause,
  ShieldX,
  TriangleAlert,
  Unplug,
  WifiOff,
  type LucideIcon,
} from 'lucide-react'
import { ctxFor } from '../../lib/actions/ctx'
import { appliesTo, fedDanger, HOST_ACTIONS } from '../../lib/actions/fed'
import { runAction } from '../../lib/actions/registry'
import { useAccount, useClock, useStore } from '../../lib/client/react'
import {
  localNotice,
  SERVICE_FILTERS,
  stateChip,
  type HostRow,
  type LinkState,
} from '../../lib/fed/admin'
import { serviceWorks } from '../../lib/fed/status'
import { hostParts } from '../../lib/invite'
import { instanceAddress, instanceName } from '../../lib/names'
import { fullTimeOf, STAMP_MAX } from '../../lib/timestamps'
import { Button } from '../controls'
import { useHostStatus } from '../host_chip'
import { Inset, Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { FedKeys } from './fed_keys'

const ICONS: Record<LinkState, LucideIcon> = {
  ok: CircleCheck,
  unknown: CircleHelp,
  degraded: TriangleAlert,
  unreachable: WifiOff,
  refused_by_them: ShieldX,
  paused: CirclePause,
  halted: OctagonPause,
  version: ClockAlert,
  unsupported: Unplug,
  identity: KeyRound,
  blocked: Ban,
}

export function FedState({ state }: { state: LinkState }) {
  const { tone, label } = stateChip(state)
  const Icon = ICONS[state]
  return (
    <Surface
      as="span"
      row
      gap="2xs"
      radius="full"
      pad="sm"
      inset="chip"
      tone="plain"
      text="xs"
      look={tone}
      place="shrink-0"
      title={label}
      aria-label={label}
      data-fed-state={state}
    >
      <Icon size={14} aria-hidden />
      {label}
    </Surface>
  )
}

export function HostSummary({ row, detail = false }: { row: HostRow; detail?: boolean }) {
  const now = useClock().now() / 1000
  const allowList = useStore(s => s.settings.fed_allowlist)
  const { host, name, version, state, last_contact: at } = row
  const notice = localNotice(detail ? row.notice : row.notice.split('\n', 1)[0], now)
  return (
    <Stack as="span" gap="xs" place="min-w-0">
      <Row as="span" gap="sm" wrap justify="between">
        <Name of={instanceAddress(host)} look="font-semibold wrap-anywhere" />
        <FedState state={state} />
      </Row>
      <Row as="span" gap="md" wrap lineGap="2xs" text="xs" ink="muted">
        {name && name !== host && <Name of={instanceName(name)} look="wrap-anywhere" />}
        <span className="wrap-anywhere">{version ? 'RChat ' + version : 'Version unknown'}</span>
        {allowList && <span>{row.allowed ? 'On allow list' : 'Outside allow list'}</span>}
        {state === 'version' && row.ours_old && (
          <span className="font-medium text-error">Local update needed</span>
        )}
      </Row>
      {notice && (
        <span className="text-sm wrap-anywhere whitespace-pre-line" data-fed-notice="admin">
          {hostParts(notice, host).map((p, i) =>
            p.host ? <Name key={i} of={instanceAddress(host)} /> : p.text
          )}
        </span>
      )}
      <Row as="span" gap="md" wrap lineGap="2xs" text="xs" ink="muted">
        <span>
          Last contact{' '}
          {at !== null && Math.abs(at) <= STAMP_MAX ? (
            <time dateTime={new Date(at * 1000).toISOString()}>{fullTimeOf(at)}</time>
          ) : (
            'unknown'
          )}
        </span>
        <span className="tabular-nums">
          Calls over the last 7 days · {row.calls_in.toLocaleString()} in /{' '}
          {row.calls_out.toLocaleString()} out
        </span>
      </Row>
    </Stack>
  )
}

function Services({ row }: { row: HostRow }) {
  const status = useHostStatus(row.host)
  return (
    <Surface pad="md" tone="base" gap="xs">
      <h2 className="font-medium">Services</h2>
      <table className="w-full table-fixed text-left text-sm wrap-anywhere">
        <thead className="text-xs text-on-surface-variant">
          <tr>
            <th scope="col">Service</th>
            <th scope="col">Offered by them</th>
            <th scope="col">From here</th>
          </tr>
        </thead>
        <tbody>
          {SERVICE_FILTERS.map(({ id, label }) => {
            if (!id) return null
            const known = status?.reachable != null && status.services[id] !== undefined
            return (
              <tr key={id} className="border-t border-outline-variant">
                <th scope="row" className="font-medium">
                  <Inset as="span" pad="xs" inset="ends">
                    {label}
                  </Inset>
                </th>
                <td>
                  {row.services.includes(id) ? 'Yes' : row.services.length ? 'No' : 'Unknown'}
                </td>
                <td>{!known ? 'Unknown' : serviceWorks(status, id) ? 'Open' : 'Unavailable'}</td>
              </tr>
            )
          })}
        </tbody>
      </table>
    </Surface>
  )
}

export function FedDetail({ row, busy }: { row: HostRow; busy: boolean }) {
  const account = useAccount()
  const settings = useStore(s => s.settings)
  const run = (id: string) => {
    const ctx = ctxFor(
      account.store.getState(),
      { kind: 'fed_host', host: row.host },
      'button',
      account
    )
    void runAction('fed.' + id, ctx)
  }
  return (
    <Stack gap="md">
      <Surface pad="md" tone="base">
        <HostSummary row={row} detail />
      </Surface>
      {settings.fed_allowlist && !row.allowed && (
        <p className="text-sm text-on-surface-variant">
          Only listed instances can exchange calls. Add this host to the allow list to enable
          contact.
        </p>
      )}
      <Row gap="xs" wrap>
        {HOST_ACTIONS.filter(
          ({ id }) => id !== 'trust' && id !== 'distrust' && appliesTo(id, row, settings)
        ).map(({ id, title, icon }) => (
          <Button
            key={id}
            icon={icon}
            disabled={busy}
            onClick={() => run(id)}
            variant={
              fedDanger(id)
                ? 'danger'
                : id === 'retry' || id === 'unblock' || id === 'allow'
                  ? 'tonal'
                  : 'text'
            }
          >
            {title}
          </Button>
        ))}
      </Row>
      <FedKeys row={row} busy={busy} />
      <Services row={row} />
    </Stack>
  )
}
