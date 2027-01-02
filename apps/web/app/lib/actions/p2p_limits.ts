// Identity and storage actions in the palette and the P2P tile menu.

import { ArrowLeftRight, Fingerprint, HardDrive, RotateCcw } from 'lucide-react'

import { LIMITS_LATER, readUserLimits, writeUserLimits } from '../p2p/user_limits'
import { signedIn } from './global'
import type { Action, ActionCtx } from './types'
export const LIMITS_RESET_TEXT = `P2P limits reset. ${LIMITS_LATER}`
import { identityActions } from './identity'
export const peerLimits = identityActions(identity => {
  const p2pAccount = ({ s }: ActionCtx) => {
    const { account, enabled } = identity().useP2p.getState()
    return account && enabled && signedIn(s) ? account : null
  }

  const keywords = ['p2p', 'peer-to-peer', 'storage', 'limits', 'background', 'advanced']
  const open =
    (kind: 'enable' | 'transfer') =>
    ({ acct }: ActionCtx) => {
      acct.identities.show(identity())
      identity().p2p.openDialog({ kind })
    }

  const p2pLimitActions: Action[] = [
    {
      id: 'p2p_setup',
      title: 'Turn on P2P',
      scope: 'p2p',
      targets: ['p2p_home'],
      group: 'settings',
      icon: Fingerprint,
      available: ({ s, target }) =>
        target.kind === 'p2p_home' &&
        signedIn(s) &&
        s.settings.p2p &&
        !identity().useP2p.getState().enabled,
      run: open('enable'),
    },
    {
      id: 'p2p_transfer',
      title: 'Transfer P2P',
      scope: 'p2p',
      targets: ['p2p_home'],
      group: 'settings',
      icon: ArrowLeftRight,
      keywords: [
        'p2p',
        'identity',
        'restore',
        'move',
        'phrase',
        'import',
        'export',
        'sync',
        'backups',
      ],
      available: ({ s, target }) => target.kind === 'p2p_home' && signedIn(s) && s.settings.p2p,
      run: open('transfer'),
    },
    {
      id: 'p2p_limits',
      title: 'P2P storage settings',
      scope: 'p2p',
      targets: ['p2p_home'],
      group: 'settings',
      icon: HardDrive,
      keywords,
      available: ctx => p2pAccount(ctx) !== null,
      run: ({ acct }) =>
        acct.store.getState().openDialog({ kind: 'settings', section: 'p2p', focus: 'p2p_limits' }),
    },
    {
      id: 'p2p_limits_reset',
      title: 'Reset P2P limits',
      scope: 'p2p',
      targets: ['p2p_home'],
      group: 'settings',
      icon: RotateCcw,
      keywords,
      available: ctx => {
        const account = p2pAccount(ctx)
        return (
          account !== null &&
          Object.keys(readUserLimits(account, ctx.acct.conn, identity().localId)).length > 1
        )
      },
      run: ctx => {
        const account = p2pAccount(ctx)
        if (!account) return
        writeUserLimits(account, { v: 1 }, ctx.acct.conn, identity().localId)
        identity().p2pHost.toast(LIMITS_RESET_TEXT)
      },
    },
  ]

  return { actions: p2pLimitActions }
})
export const p2pLimitActions = peerLimits.actions
