import { useState } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { policyOf, type AccountPolicy } from '../../lib/account_policy'
import { optionText, optionTitle } from '../../lib/admin/access'
import { serverCalled } from '../../lib/names'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Grid, Stack } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { SettingNotes } from '../settings_fields'
import { PageHeading, PageRow } from '../settings_page'
import { FieldError } from '../ui'

function VisibleServers({ policy, list }: { policy: AccountPolicy; list: 'listed' | 'auto_join' }) {
  const account = useAccount()
  const [loaded, setPage] = useState({ base: policy[list], value: policy[list] })
  // A server can be removed or renamed without changing this profile's revision.
  // A later page from the old list must not bring that server back.
  const page = loaded.base === policy[list] ? loaded.value : policy[list]
  const { run, busy, error } = useAction()
  if (!page.count) return null
  const more = () =>
    void run(async () => {
      const next = await sendTo(
        account,
        ask.call(ops.account_policy_servers, { query: { list, cursor: page.items.at(-1)?.key } })
      )
      setPage({ base: policy[list], value: { ...next, items: [...page.items, ...next.items] } })
    })
  return (
    <Stack gap="xs">
      <h4 className="text-sm font-medium">
        {list === 'listed' ? 'Allowed servers' : 'Joined automatically'}
      </h4>
      {page.items.map(item => (
        <Name key={item.key} of={serverCalled(item.name)} look="text-sm wrap-anywhere" />
      ))}
      {page.more && (
        <Button busy={busy} onClick={more}>
          More servers
        </Button>
      )}
      <FieldError message={error} />
    </Stack>
  )
}

const limits = [
  ['servers_per_account', 'Server memberships', 'servers'],
  ['upload_mib', 'Maximum upload', 'MB'],
  ['message_chars', 'Message length', 'characters'],
  ['upload_budget_mib', 'File storage', 'MB'],
  ['letter_storage_mib', 'Letter storage', 'MB'],
] as const

export function PolicySummary({ policy }: { policy: AccountPolicy }) {
  const rows = limits.flatMap(([key, title, unit]) => {
    const value = policy.values[key]
    if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) return []
    if (!value && key !== 'upload_mib' && key !== 'message_chars') return []
    return [{ key, title, description: `${value.toLocaleString()} ${unit}` }]
  })
  const restrictions = policy.restricted
    .filter(key => Object.hasOwn(policy.values, key) && !rows.some(row => row.key === key))
    .map(key => ({ key, title: optionTitle(key), description: optionText(policy.values[key]) }))
  return (
    <Stack gap="md" look="wrap-anywhere">
      {policy.label && (
        <Covered what="value" as="strong">
          {policy.label}
        </Covered>
      )}
      {policy.message && (
        <Covered what="value" as="p" look="text-sm wrap-anywhere">
          {policy.message}
        </Covered>
      )}
      {policy.restricted.length === 0 && !rows.length && (
        <p className="text-sm text-on-surface-variant">No additional restrictions.</p>
      )}
      <Stack as="dl" gap="sm" look="@container empty:hidden">
        {[...rows, ...restrictions].map(({ key, title, description }) => (
          <Grid key={key} cols={1} align="baseline" gap="md" lineGap="3xs" look="@xs:grid-cols-2">
            <dt className="text-sm">{title}</dt>
            <dd className="text-sm font-medium tabular-nums @xs:text-right">{description}</dd>
          </Grid>
        ))}
      </Stack>
      {policy.unenforceable.map(key => (
        <p key={key} className="text-sm">
          {optionTitle(key)} cannot be required while this feature is off.
        </p>
      ))}
      <VisibleServers key={'listed' + policy.rev} policy={policy} list="listed" />
      <VisibleServers key={'auto' + policy.rev} policy={policy} list="auto_join" />
    </Stack>
  )
}

export function AccountLimits() {
  const policy = useStore(policyOf)
  const member = useStore(s => !!s.me && !s.guest)
  const pending = useStore(s => s.policyPending)
  if (!member) return null
  return (
    <PageRow id="user_limits">
      <PageHeading>Limits on this account</PageHeading>
      <SettingNotes>
        {policy ? (
          <PolicySummary policy={policy} />
        ) : (
          <p className="text-sm text-on-surface-variant">
            {pending ? 'Loading account limits…' : 'Account limits are unavailable.'}
          </p>
        )}
      </SettingNotes>
    </PageRow>
  )
}
