'use client'

import { ShieldAlert } from 'lucide-react'
import { useStore } from 'zustand'
import { openActionMenu } from '../lib/actions/menu'
import { useAccount } from '../lib/client/react'
import { unnamed } from '../lib/label'
import { dismissNetworkNotice, networkStatus, setPaused } from '../lib/platform/network_status'
import type { ProxyEvent } from '../lib/platform/network'
import { Banner, BannerAction } from './banner'
import { Covered } from './covered'

const held = {
  paused: 'All traffic is on hold.',
  restart: 'Restarting to apply your proxy. Nothing loads until then.',
  unreadable: "Proxy settings can't be read. Traffic is on hold.",
  newer: 'These proxy settings came from a newer version of the app. Traffic is on hold.',
  engine: 'Tor and I2P need a newer version of the app. Traffic is on hold.',
  unsupported: 'This device cannot apply your proxy. Traffic is on hold.',
}

function explanation(issue: ProxyEvent) {
  switch (issue.kind) {
    case 'held':
      return held[issue.why]
    case 'androidShared':
      return 'Other apps on this phone can reach your proxy through this app while it runs.'
    case 'auth':
      return "The proxy didn't accept the user name or password."
    case 'refused':
      return 'The proxy refused the connection.'
    case 'unreachable':
      return "Proxy can't be reached. Messages wait until it's back."
    case 'blocked':
      return (
        <>
          This proxy setup blocks{' '}
          <Covered what="address">
            {issue.host}:{issue.port}
          </Covered>
          .
        </>
      )
    case 'previewsOff':
      return 'Link previews in servers this app hosts are off while this proxy is set.'
    default:
      return null
  }
}

export const networkMenu = (x: number, y: number) => openActionMenu(x, y, { kind: 'network' })

export function NetworkNotice({
  issue,
  open,
  resume,
}: {
  issue: ProxyEvent
  open: () => void
  resume: () => void
}) {
  const text = explanation(issue)
  if (!text) return null
  const paused = issue.kind === 'held' && issue.why === 'paused'
  const restarting = issue.kind === 'held' && issue.why === 'restart'
  return (
    <Banner
      role={paused ? 'status' : 'alert'}
      icon={ShieldAlert}
      tone={
        paused || issue.kind === 'androidShared' || issue.kind === 'previewsOff'
          ? 'notice'
          : 'danger'
      }
      data={{ 'data-network-notice': issue.kind }}
      menu={networkMenu}
      dismiss={
        issue.kind === 'blocked' || issue.kind === 'previewsOff'
          ? {
              label: unnamed('Dismiss network notice'),
              run: dismissNetworkNotice,
            }
          : undefined
      }
      actions={
        !restarting && (
          <>
            {paused && <BannerAction onClick={resume}>Resume</BannerAction>}
            <BannerAction onClick={open}>
              {issue.kind === 'blocked' ? 'Add an exception' : 'Network settings'}
            </BannerAction>
          </>
        )
      }
    >
      {text}
    </Banner>
  )
}

export function NetworkBanner({ recover }: { recover?: () => void }) {
  const account = useAccount()
  const issue = useStore(networkStatus, s => s.issue)
  if (!issue) return null
  return (
    <NetworkNotice
      issue={issue}
      open={
        recover ??
        (() =>
          account.store.getState().openDialog({
            kind: 'settings',
            section: 'network',
            focus: issue.kind === 'blocked' ? 'proxy_exception' : undefined,
          }))
      }
      resume={() =>
        void setPaused(false).catch(() =>
          account.store.getState().setError('Network traffic could not be resumed.')
        )
      }
    />
  )
}
