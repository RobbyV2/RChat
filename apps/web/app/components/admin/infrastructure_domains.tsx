'use client'

import { useState } from 'react'
import { RefreshCw } from 'lucide-react'
import { ask, asked, ops } from '../../lib/asks'
import type { ResultOf } from '../../lib/api/ops'
import { useStore } from '../../lib/client/react'
import { instanceAddress, instanceName } from '../../lib/names'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountPages, useAccountSource } from '../loaded'
import { Name } from '../name'
import { PageRow } from '../settings_page'
import { CopyButton } from '../share_code'
import { AddDomain, DomainActions } from './domain_actions'
import { OperatorPanel } from './infrastructure'

type Domain = ResultOf<typeof ops.admin_domains>['domains'][number]
const when = (seconds: number) => new Date(seconds * 1000).toLocaleString()

export function DomainSummary({ domain, detail = false }: { domain: Domain; detail?: boolean }) {
  const open = useStore(s => s.openAdmin)
  const { primary, host, label, source, listed, state, sessions, accounts } = domain
  const signIn =
    domain.signin_rule === 'any'
      ? 'Any account'
      : domain.signin_rule === 'made_here'
        ? 'Accounts created here'
        : domain.signin_rule === 'profiles'
          ? 'Selected profiles'
          : domain.signin_rule
  const origin = primary
    ? 'PUBLIC_URL'
    : source === 'env'
      ? 'SITE_DOMAINS'
      : source === 'file'
        ? 'Config file'
        : source
  return (
    <Surface pad="md" radius="lg" gap="sm">
      <Row gap="sm" wrap>
        <Name
          as="h3"
          of={instanceAddress(host)}
          place="min-w-0 flex-1"
          look="font-medium wrap-anywhere"
        />
        <CopyButton text={host} label="Copy host" />
      </Row>
      {label && <Name of={instanceName(label)} look="text-sm wrap-anywhere" />}
      <p className="text-sm wrap-anywhere">
        {primary && 'Primary · '}
        {state === 'active'
          ? 'Active'
          : state === 'disabled'
            ? 'Disabled'
            : state === 'pending'
              ? 'Pending'
              : state}
        {' · '}
        {origin}
        {!primary && !listed && ' · Unlisted'}
      </p>
      <p className="text-sm">
        {sessions} {sessions === 1 ? 'session' : 'sessions'} · {accounts}{' '}
        {accounts === 1 ? 'account created here' : 'accounts created here'}
      </p>
      {domain.forced && <p className="text-sm">Activated by an operator without verification</p>}
      {detail && state !== 'disabled' && (
        <p className="text-sm wrap-anywhere">
          Sign-in · {signIn} · New accounts ·{' '}
          <Covered what="value">{domain.signup_profile ?? 'Default profile'}</Covered>
          {domain.cap_profile && (
            <>
              {' '}
              · Session cap · <Covered what="value">{domain.cap_profile}</Covered>
            </>
          )}
        </p>
      )}
      {detail && domain.overrides.length > 0 && (
        <p className="text-sm wrap-anywhere">
          Overrides · <Covered what="value">{domain.overrides.join(', ')}</Covered>
        </p>
      )}
      {detail ? (
        <p className="text-xs text-on-surface-variant">
          Added {when(domain.created_at)}
          {domain.checked_at != null && ' · Last check ' + when(domain.checked_at)}
          {domain.verified_at != null
            ? ' · Last verified ' + when(domain.verified_at)
            : ' · No verification recorded'}
        </p>
      ) : (
        <Button place="self-start" onClick={() => open('domains', String(domain.id))}>
          Domain details
        </Button>
      )}
    </Surface>
  )
}

function DomainProviders({ id }: { id: number }) {
  const [load, source] = useAccountSource(
    signal => ask.call(ops.admin_domain_sso, { path: { id }, signal }),
    [id]
  )
  return (
    <Surface pad="md" radius="lg" gap="sm">
      <Row gap="sm" justify="between" wrap>
        <h3 className="font-medium">Identity provider registration</h3>
        <Button icon={RefreshCw} onClick={source.refresh}>
          Refresh
        </Button>
      </Row>
      <Loaded load={load} what="domain sign-in providers">
        {({ providers }) =>
          providers.length === 0 ? (
            <p>No identity providers are offered on this domain.</p>
          ) : (
            providers.map(provider => (
              <Stack key={provider.id} gap="sm">
                <h4 className="font-medium">
                  <Covered what="value">{provider.name}</Covered>
                </h4>
                {(
                  [
                    ['Callback', provider.callback, 'Copy callback'],
                    ['After sign-out', provider.post_logout, 'Copy sign-out redirect'],
                    [
                      'Back-channel logout',
                      provider.backchannel_logout,
                      'Copy back-channel logout address',
                    ],
                  ] as const
                ).map(([title, url, label]) => (
                  <Row key={title} gap="sm" wrap>
                    <Stack gap="xs" place="min-w-0 flex-1">
                      <span className="text-sm">{title}</span>
                      <code className="text-xs wrap-anywhere">
                        <Covered what="address">{url}</Covered>
                      </code>
                    </Stack>
                    <CopyButton text={url} label={label} />
                  </Row>
                ))}
                {provider.also_offered_on.length > 0 && (
                  <p className="text-sm wrap-anywhere">
                    Also available on{' '}
                    <Covered what="address">{provider.also_offered_on.join(', ')}</Covered>
                  </p>
                )}
              </Stack>
            ))
          )
        }
      </Loaded>
    </Surface>
  )
}

function ProviderDetails({ id }: { id: number }) {
  const [open, setOpen] = useState(false)
  return (
    <>
      <Button place="self-start" onClick={() => setOpen(value => !value)}>
        {open ? 'Hide provider registration' : 'Show provider registration'}
      </Button>
      {open && <DomainProviders id={id} />}
    </>
  )
}

function DomainPages() {
  const open = useStore(s => s.openAdmin)
  const [load, source] = useAccountPages<Domain>(
    (cursor, signal) =>
      asked(
        ask.call(ops.admin_domains, {
          query: { after: cursor === null ? undefined : Number(cursor) },
          signal,
        }),
        data => ({ items: data.domains, next: data.next === null ? null : String(data.next) })
      ),
    domain => domain.id,
    []
  )
  return (
    <Stack gap="md">
      <Row wrap gap="sm" justify="between">
        <h2 className="font-medium">Site domains</h2>
        <Row gap="sm" wrap>
          <AddDomain onAdded={id => open('domains', String(id))} />
          <Button icon={RefreshCw} onClick={source.refresh}>
            Refresh
          </Button>
        </Row>
      </Row>
      <p className="text-sm">
        These addresses share the same accounts and servers. Sign-up and sign-in rules can vary by
        domain. Unlisted addresses stay out of public discovery.
      </p>
      <Loaded load={load} what="site domains" empty="No domains configured. Check PUBLIC_URL.">
        {pages => (
          <>
            {pages.items.map(domain => (
              <DomainSummary key={domain.id} domain={domain} />
            ))}
            <More pages={pages} label="Show more domains" />
          </>
        )}
      </Loaded>
      <Surface pad="md" radius="lg" gap="sm" text="sm">
        <h3 className="font-medium">Adding a domain</h3>
        <p>
          Use a public HTTPS domain for PUBLIC_URL. Point the new name at this site and give your
          proxy a certificate for it. Each domain must serve its own API.
        </p>
        <p>
          Add a section such as <code>[domains.staff]</code> with{' '}
          <code>host = "staff.example.org"</code> to your existing configuration file. Set{' '}
          <code>listed = false</code> to keep the name out of discovery.
        </p>
        <p>
          Review the file in Config before applying it. Removing a file-managed domain ends its
          sessions.
        </p>
        <Button place="self-start" onClick={() => open('config')}>
          Open Config
        </Button>
      </Surface>
    </Stack>
  )
}

export function DomainsSection({ item }: { item: string | null }) {
  if (item === null)
    return (
      <PageRow id="site_domains">
        <DomainPages />
      </PageRow>
    )
  const id = Number(item)
  if (!Number.isSafeInteger(id) || id <= 0 || String(id) !== item)
    return <p role="alert">Invalid domain identifier.</p>
  return (
    <OperatorPanel
      id="site_domains"
      title="Domain details"
      read={signal => ask.call(ops.admin_domain, { path: { id }, signal })}
    >
      {(domain, refresh) => (
        <>
          <DomainSummary domain={domain} detail />
          {domain.state === 'active' && <ProviderDetails key={domain.id} id={domain.id} />}
          <DomainActions key={domain.id} domain={domain} refresh={refresh} />
        </>
      )}
    </OperatorPanel>
  )
}
