import { Globe, Pause, Play, Search } from 'lucide-react'
import { inShell } from '../platform/desktop'
import { networkStatus, setPaused } from '../platform/network_status'
import type { Action } from './types'

const common = { targets: ['network'], scope: 'global', group: 'settings' } as const

export const networkActions: Action[] = [
  {
    ...common,
    id: 'network.open',
    title: 'Network settings',
    icon: Globe,
    keywords: ['proxy', 'relay', 'WebRTC'],
    available: () => inShell(),
    run: ({ acct }) => acct.store.getState().openDialog({ kind: 'settings', section: 'network' }),
  },
  {
    ...common,
    id: 'network.check',
    title: 'Check my visible IP address',
    icon: Search,
    secret: true,
    available: () => inShell() && networkStatus.getState().issue?.kind !== 'held',
    run: ({ acct }) =>
      acct.store
        .getState()
        .openDialog({ kind: 'settings', section: 'network', focus: 'network_check' }),
  },
  {
    ...common,
    id: 'network.pause',
    title: 'Hold all traffic now',
    icon: Pause,
    available: () =>
      inShell() &&
      networkStatus.getState().canPause &&
      networkStatus.getState().issue?.kind !== 'held',
    run: () => setPaused(true),
  },
  {
    ...common,
    id: 'network.resume',
    title: 'Resume network traffic',
    icon: Play,
    available: () => {
      const { issue } = networkStatus.getState()
      return inShell() && issue?.kind === 'held' && issue.why === 'paused'
    },
    run: () => setPaused(false),
  },
]
