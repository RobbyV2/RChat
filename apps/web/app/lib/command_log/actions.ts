import { History, Pause, Trash2 } from 'lucide-react'
import type { Action, ActionCtx } from '../actions/types'
import { CommandLog } from './session'

// Only a session with an attached log can see or act on these commands.

const logFor = (ctx: ActionCtx) => CommandLog.current(ctx.acct)
const common = {
  scope: 'global',
  group: 'settings',
  available: (ctx: ActionCtx) => !!logFor(ctx),
} as const
export const logActions: Action[] = [
  {
    ...common,
    id: 'command_log.open',
    icon: History,
    title: 'Command log',
    run: ctx => ctx.acct.store.getState().openDialog({ kind: 'settings', section: 'command_log' }),
  },
  {
    ...common,
    id: 'command_log.pause',
    icon: Pause,
    title: 'Pause command logging',
    checked: ctx => !!logFor(ctx)?.paused(),
    run: async ctx => {
      const log = logFor(ctx)
      if (log)
        await log
          .setPreferences({ on: log.paused() })
          .catch(
            ctx.acct.lifetime.inSession(() => ctx.s.setError('Could not save command log settings'))
          )
    },
  },
  {
    ...common,
    id: 'command_log.clear',
    icon: Trash2,
    title: 'Clear command log',
    danger: true,
    args: [
      {
        kind: 'confirm',
        title: 'Clear command log?',
        body: () => 'Delete all entries for this account on this device?',
        confirm: 'Clear all',
      },
    ],
    run: async ctx => {
      await logFor(ctx)
        ?.clear()
        .catch(ctx.acct.lifetime.inSession(() => ctx.s.setError('Could not clear the command log')))
    },
  },
]
