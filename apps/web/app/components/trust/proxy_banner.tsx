'use client'

import { ShieldAlert } from 'lucide-react'
import { useState } from 'react'
import { useAccount } from '../../lib/client/react'
import type { AccountSession } from '../../lib/client/session'
import { useLive } from '../../lib/place/react'
import { derived } from '../../lib/place/live'
import { openInBrowser } from '../../lib/platform'
import { PROXY_PARTS } from '../../lib/trust/view'
import { instanceAddress } from '../../lib/names'
import { unnamed } from '../../lib/label'
import { Name } from '../name'
import { Banner, BannerAction } from '../banner'
import { Button } from '../controls'

// Whether an API answer of this account's instance was a page from something in front of it (a
// challenge proxy checking browsers), until an answer of its own comes again.
const useBlocked = (account: AccountSession) => {
  const [live] = useState(() => derived(account.conn.trust.state, s => s.proxyPage))
  return useLive(live)
}

function ProxyLine({ account }: { account: AccountSession }) {
  const host = <Name of={instanceAddress(account.conn.host)} />
  return (
    <>
      {PROXY_PARTS[0]}
      {host}
      {PROXY_PARTS[1]}
      {host}
      {PROXY_PARTS[2]}
    </>
  )
}

const open = (account: AccountSession) => void openInBrowser(account.conn.origin)

// On the account's views.
export function ProxyBanner() {
  const account = useAccount()
  const [shut, setShut] = useState(false)
  const blocked = useBlocked(account)
  if (!blocked || shut) return null
  return (
    <Banner
      tone="notice"
      role="alert"
      icon={ShieldAlert}
      data={{ 'data-proxy-banner': '' }}
      actions={<BannerAction onClick={() => open(account)}>Open in browser</BannerAction>}
      dismiss={{ label: unnamed('Close'), run: () => setShut(true) }}
    >
      <ProxyLine account={account} />
    </Banner>
  )
}

// On the loading screen, which is all the app shows while the proxy blocks every answer.
export function BootProxyNote() {
  const account = useAccount()
  const blocked = useBlocked(account)
  if (!blocked) return null
  return (
    <>
      <span
        data-proxy-banner=""
        role="alert"
        className="text-center text-sm wrap-anywhere text-on-surface"
      >
        <ProxyLine account={account} />
      </span>
      <Button onClick={() => open(account)}>Open in browser</Button>
    </>
  )
}
