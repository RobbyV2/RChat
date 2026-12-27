'use client'

import { useLayoutEffect, useMemo, useState } from 'react'
import { ArrowLeft, Plus, RefreshCw } from 'lucide-react'
import { known } from '../../lib/asks'
import { registerAppActions } from '../../lib/actions'
import { appliesTo, bindFedPanel } from '../../lib/actions/fed'
import { openActionMenu } from '../../lib/actions/menu'
import { useAccount } from '../../lib/client/react'
import {
  attentionLabel,
  FILTERS,
  hostResults,
  needsAttention,
  SERVICE_FILTERS,
  type Filter,
  type HostRow,
  type KeyAction,
} from '../../lib/fed/admin'
import { hostPage, changeHost, newHost } from '../../lib/fed/requests'
import type { FedService } from '../../lib/fed/status'
import type { Load, Pages, PagesSource } from '../../lib/load'
import { errorText, useStore } from '../../lib/store'
import type { AdminPlace } from '../../lib/store_types'
import { homeHost } from '../../lib/remote/servers'
import { longPress } from '../context_menu'
import { Badge, Button, ListRow, Select } from '../controls'
import { AccountLabel } from '../instance_badge'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, Refreshed, useAccountPages, useAction } from '../loaded'
import { NameInput } from '../name'
import { PageRow } from '../settings_page'
import { Chips, FieldError, Note, fieldCls } from '../ui'
import { FedDetail, HostSummary } from './fed_detail'
import { FedKeyDialog } from './fed_keys'
import { RoomHides } from '../remote/hidden'

// The nav and the section share the same pages. Closing site administration drops them.
export function useFedHosts(open: boolean) {
  const enabled = useStore(s => open && !!s.me?.is_site_admin && !s.guest)
  const [keyNotice, setKeyNotice] = useState<string | null>(null)
  const [load, source] = useAccountPages<HostRow>(
    (cursor, signal) =>
      enabled ? hostPage(cursor, signal, setKeyNotice) : known({ items: [], next: null }),
    row => row.host,
    [enabled],
    { showEmpty: false }
  )
  const hosts = useMemo(() => load.map(pages => ({ ...pages, keyNotice })), [load, keyNotice])
  return [hosts, source] as const
}

type HostLoad = Load<Pages<HostRow> & { keyNotice?: string | null }>

export function FedAttention({ load }: { load: HostLoad }) {
  if (load.status !== 'ready') return null
  return (
    <Refreshed<Pages<HostRow> | null> load={load} known={null}>
      {pages => {
        if (!pages) return null
        const count = pages.items.filter(needsAttention).length
        const label = attentionLabel(count)
        const partial = !!pages.more || pages.loadingMore
        return (
          label && (
            <Badge aria-label={partial ? label + ' among loaded hosts' : label}>
              {count}
              {partial && '+'}
            </Badge>
          )
        )
      }}
    </Refreshed>
  )
}

export function FedSection({ load, source }: { load: HostLoad; source: PagesSource<HostRow> }) {
  const admin = useStore(s => !!s.me?.is_site_admin && !s.guest)
  const info = useStore(s => s.instance)
  const host = useStore(s => (s.adminPage?.section === 'fed' ? s.adminPage.item : null))
  const openAdmin = useStore(s => s.openAdmin)
  if (!admin) return null
  return (
    <Stack gap="md">
      <Row gap="sm" wrap justify="between">
        {host !== null && (
          <Button icon={ArrowLeft} onClick={() => openAdmin('fed')} place="hidden md:inline-flex">
            Other instances
          </Button>
        )}
        <AccountLabel />
        {host === null && (
          <Button icon={RefreshCw} onClick={source.refresh}>
            Refresh
          </Button>
        )}
      </Row>
      {info && (!('fed' in info) || !info.fed) && (
        <p role="status" className="text-sm text-on-surface-variant">
          {info.public_url.startsWith('https://')
            ? 'This site does not advertise the instance protocol. Check PUBLIC_URL and the installed RChat version.'
            : 'Other instances need a public HTTPS address (PUBLIC_URL).'}
        </p>
      )}
      {host === null && <RoomHides />}
      <Loaded load={load} what="other instances">
        {pages => (
          <>
            {pages.keyNotice && (
              <Surface pad="md" tone="error" role="alert">
                {pages.keyNotice}
              </Surface>
            )}
            <FedList pages={pages} host={host} source={source} />
          </>
        )}
      </Loaded>
    </Stack>
  )
}

type Review = {
  host: string
  action: KeyAction
  kid?: string
  page: AdminPlace
  session: AbortSignal
}

export function FedList({
  pages,
  host,
  source,
}: {
  pages: Pages<HostRow>
  host: string | null
  source: Pick<PagesSource<HostRow>, 'change'>
}) {
  const account = useAccount()
  const openAdmin = useStore(s => s.openAdmin)
  const page = useStore(s => s.adminPage)
  const settings = useStore(s => s.settings)
  const adding = page?.section === 'fed' && page.row === 'add_instance'
  const [address, setAddress] = useState('')
  const [review, setReview] = useState<Review | null>(null)
  const { run, busy, error, fail } = useAction()
  const [filter, setFilter] = useState<Filter>('all')
  const [service, setService] = useState<FedService | null>(null)
  const [q, setQ] = useState('')
  const rows = pages.items
  const partial = !!pages.more || pages.loadingMore
  const reviewing =
    review && review.page === page && !review.session.aborted
      ? rows.find(
          row => row.host === review.host && appliesTo(review.action, row, settings, review.kid)
        )
      : null
  const dialog = review && reviewing && (
    <FedKeyDialog
      row={reviewing}
      action={review.action}
      kid={review.kid}
      submit={change => changeHost(account, source, reviewing.host, change)}
      close={() => setReview(null)}
    />
  )
  useLayoutEffect(() => {
    registerAppActions()
    return bindFedPanel(account, {
      rows,
      busy: busy || !!reviewing,
      chooseKey(host, action, kid) {
        if (page?.section === 'fed') {
          fail(null)
          setReview({ host, action, kid, page, session: account.lifetime.sessionMark() })
        }
      },
      apply(host, action) {
        void run(() => changeHost(account, source, host, action), {
          guard: account.lifetime.inSession,
          text: errorText,
        })
      },
    })
  }, [account, rows, busy, run, fail, page, reviewing, source])

  if (host !== null) {
    const selected = rows.find(row => row.host === host)
    return (
      <Stack gap="sm">
        {dialog}
        <FieldError message={error} />
        {selected ? (
          <FedDetail row={selected} busy={busy} />
        ) : (
          <>
            <Note>{partial ? 'Looking for the selected host…' : 'Instance not found.'}</Note>
            <More pages={pages} auto />
          </>
        )}
      </Stack>
    )
  }

  const { counts, shown } = hostResults(rows, q, service, filter)
  const add = () =>
    void run(
      async () => {
        const other = newHost(address, homeHost(account.store.getState()) || account.conn.host)
        const added = await changeHost(account, source, other, 'add')
        if (!added || page !== account.store.getState().adminPage) return
        setAddress('')
        openAdmin('fed', added.host)
      },
      { guard: account.lifetime.inSession, text: errorText }
    )
  return (
    <Stack gap="md">
      {dialog}
      {adding ? (
        <PageRow id="add_instance">
          <Surface
            as="form"
            pad="md"
            tone="base"
            gap="sm"
            onSubmit={event => {
              event.preventDefault()
              add()
            }}
          >
            <label className="text-sm">
              Instance host
              <NameInput
                autoFocus
                required
                autoComplete="off"
                autoCapitalize="none"
                spellCheck={false}
                className={fieldCls}
                placeholder="chat.example.org:8443"
                disabled={busy}
                value={address}
                onChange={event => {
                  setAddress(event.target.value)
                  fail(null)
                }}
              />
            </label>
            <Note>
              {settings.fed === false
                ? 'The instance protocol is off. Adding a host only saves its address.'
                : settings.fed_allowlist
                  ? 'Adding a host does not add it to the allow list. You can allow it on the next screen.'
                  : 'RChat will try to contact the host over HTTPS.'}
            </Note>
            <FieldError message={error} />
            <Row gap="xs" justify="end">
              <Button
                disabled={busy}
                onClick={() => {
                  setAddress('')
                  fail(null)
                  openAdmin('fed')
                }}
              >
                Cancel
              </Button>
              <Button type="submit" variant="filled" busy={busy} disabled={!address.trim()}>
                Add instance
              </Button>
            </Row>
          </Surface>
        </PageRow>
      ) : (
        <Button
          variant="tonal"
          icon={Plus}
          place="self-start"
          disabled={busy}
          onClick={() => openAdmin('fed', null, 'add_instance')}
        >
          Add an instance
        </Button>
      )}
      <Chips
        label="Connection state"
        value={filter}
        onChange={setFilter}
        compact
        options={FILTERS.map(({ id, label }) => ({ value: id, label: label + ' ' + counts[id] }))}
      />
      <Row gap="sm" wrap>
        <Select
          label="Service"
          labelShown={false}
          value={service ?? ''}
          onChange={e => setService(SERVICE_FILTERS.find(f => f.id === e.target.value)?.id ?? null)}
        >
          {SERVICE_FILTERS.map(({ id, label }) => (
            <option key={id ?? ''} value={id ?? ''}>
              {id ? label : 'All services'}
            </option>
          ))}
        </Select>
        <NameInput
          type="search"
          aria-label="Search hosts"
          placeholder="Search hosts"
          value={q}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          onChange={e => setQ(e.target.value)}
        />
      </Row>
      {partial && <Note>Search and counts cover the {rows.length} instances loaded so far.</Note>}
      {!adding && <FieldError message={error} />}
      {!shown.length && (
        <p role="status" className="text-sm text-on-surface-variant">
          {!rows.length && !partial ? 'No other instances yet.' : 'No matching instances.'}
        </p>
      )}
      <Stack gap="xs" as="ul" aria-label="Other instances">
        {shown.map(row => (
          <li key={row.host}>
            <ListRow
              variant="card"
              wrap
              chevron
              label={<HostSummary row={row} />}
              onClick={() => openAdmin('fed', row.host)}
              {...longPress((x, y) =>
                openActionMenu(x, y, { kind: 'fed_host', host: row.host }, {}, account)
              )}
            />
          </li>
        ))}
      </Stack>
      <More pages={pages} label="Load more instances" />
    </Stack>
  )
}
