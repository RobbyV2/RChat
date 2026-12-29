'use client'

import { Name, useNameLabels } from './name'
import { accountLabel, instanceAddress, instanceName, labelWith } from '../lib/names'
import { Globe } from 'lucide-react'
import { useStore } from '../lib/store'
import { useAccount, useConn } from '../lib/client/react'
import { accountNoticeLabel, instanceLabel, labelParts } from '../lib/instance_label'
import { openActionMenu } from '../lib/actions/menu'
import { longPress } from './context_menu'
import { Grid, Stack, Surface } from './layout'
import { ROW_INSET } from '../lib/layout'
import { CardButton } from './controls'

// What the copy calls this instance: its name, or its host when the name tells nothing.
export function useInstanceLabel() {
  const info = useStore(s => s.instance)
  const conn = useConn()
  const host = useStore(s => s.instanceHost) || conn.host
  return { label: instanceLabel(info, host), host }
}

// Text that may name the instance, the name hidden in streamer mode like other names.
export function LabelText({ text, name }: { text: string; name?: string }) {
  const { label } = useInstanceLabel()
  return (
    <>
      {labelParts(text, name ?? label).map((p, i) =>
        p.label ? <Name key={i} of={instanceName(p.text)} /> : p.text
      )}
    </>
  )
}

export function AccountLabel({ notice = false }: { notice?: boolean }) {
  const account = useAccount()
  const username = useStore(s => s.me?.username ?? account.credentialTarget)
  const info = useStore(s => s.instance) ?? account.conn.info
  return (
    <Name
      of={accountLabel(
        notice
          ? accountNoticeLabel(username, info, account.conn.host)
          : (username ?? '~guest') + '@' + account.conn.host
      )}
      look="block truncate text-xs"
    />
  )
}

export function InstanceChip({ host }: { host: string }) {
  const label = useNameLabels()
  return (
    <Surface
      title={label.line(
        'Lives on another RChat instance',
        () => labelWith`Lives on ${label(instanceAddress(host))}, another RChat instance`
      )}
      as="span"
      pad="sm"
      inset="chip"
      gap="2xs"
      row
      tone="plain"
      radius="full"
      look="bg-tertiary-container text-2xs leading-4 font-medium text-on-tertiary-container"
      place="inline-flex max-w-full min-w-0"
    >
      <Globe size={11} className="shrink-0" />
      <Name of={instanceAddress(host)} look="truncate" />
    </Surface>
  )
}

export function RailInstance({ open, onClick }: { open: boolean; onClick: () => void }) {
  const acct = useAccount()

  const { label, host } = useInstanceLabel()
  const say = useNameLabels()
  const signedIn = useStore(s => s.me !== null)
  const named = label !== host
  const title = say.line('Account menu and settings', () =>
    named
      ? labelWith`Account menu and settings for ${say(instanceName(label))} (${say(instanceAddress(host))})`
      : labelWith`Account menu and settings for ${say(instanceAddress(host))}`
  )
  return (
    <div className="flex w-15 shrink-0 justify-center">
      <CardButton
        aria-haspopup="dialog"
        data-switcher-tile
        open={open}
        onClick={onClick}
        {...(signedIn
          ? longPress((x, y) => openActionMenu(x, y, { kind: 'home' }, undefined, acct))
          : {})}
        column
        pad="sm"
        title={title}
        label={title}
        place="w-full"
      >
        <Globe size={16} className="shrink-0" />
        <Name
          of={instanceName(label)}
          look="w-full truncate text-center text-3xs leading-3 font-semibold text-on-surface"
        />
        {named && (
          <Name of={instanceAddress(host)} look="w-full truncate text-center text-3xs leading-3" />
        )}
      </CardButton>
    </div>
  )
}

function DetailRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <Surface tone="plain" radius="none" {...ROW_INSET}>
      <Grid cols={1} gap="md" lineGap="3xs" align="baseline" look="@xs:grid-cols-2">
        <dt className="text-sm text-on-surface-variant">{label}</dt>
        <dd className="text-sm wrap-anywhere text-on-surface @xs:text-right">{children}</dd>
      </Grid>
    </Surface>
  )
}

export function InstanceDetails() {
  const info = useStore(s => s.instance)
  const { label, host } = useInstanceLabel()
  return (
    <Stack gap="md">
      <Stack as="dl" gap="none" divided look="@container">
        <DetailRow label="Instance ID">
          <span className="font-mono text-xs">{info?.id ?? 'Unknown'}</span>
        </DetailRow>
        <DetailRow label="Version">{info?.version ?? 'Unknown'}</DetailRow>
        <DetailRow label="API version">{info?.api_version ?? 'Unknown'}</DetailRow>
      </Stack>
      <Surface tone="plain" radius="none" {...ROW_INSET}>
        <p className="text-xs wrap-anywhere text-on-surface-variant">
          Your account, servers and DMs
          {label === host ? null : (
            <>
              {' '}
              on <Name of={instanceName(label)} />
            </>
          )}{' '}
          live on <Name of={instanceAddress(host)} />. Other instances are run by other people; what
          comes from them is marked with its instance.
        </p>
      </Surface>
    </Stack>
  )
}
