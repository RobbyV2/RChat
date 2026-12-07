import type { ViewingTarget } from '../viewing'
import type { Action, ActionCtx } from './types'

// A channel's choices about viewing it, hosted and P2P.
export const viewingActions = (
  target: (ctx: ActionCtx) => ViewingTarget | null,
  manages: (ctx: ActionCtx) => boolean,
  label: (ctx: ActionCtx, sensitive: boolean) => void
): Action[] => {
  const at = { scope: 'channel', targets: ['channel', 'p2p_channel'], order: 880 } as const
  return [
    {
      ...at,
      id: 'channel_personal_label',
      title: 'Mark sensitive on this device',
      available: ctx => !!target(ctx),
      checked: ctx => {
        const t = target(ctx)
        return !!t && ctx.acct.viewing.personallyMarked(t)
      },
      run: ctx => {
        const t = target(ctx)
        if (t) ctx.acct.viewing.markPersonally(t, !ctx.acct.viewing.personallyMarked(t))
      },
    },
    {
      ...at,
      id: 'channel_hide_content',
      title: 'Hide channel again',
      available: ctx => {
        const t = target(ctx)
        return !!t && ctx.acct.viewing.needsWarning(t) && !!ctx.acct.viewing.canView(t)
      },
      run: ctx => {
        const t = target(ctx)
        if (t) ctx.acct.viewing.forgetViewing(t)
      },
    },
    {
      ...at,
      id: 'channel_shared_label',
      title: 'Mark sensitive for everyone',
      available: ctx => !!target(ctx) && manages(ctx),
      checked: ctx => target(ctx)?.sensitive === true,
      run: ctx => {
        const t = target(ctx)
        if (t && manages(ctx)) label(ctx, !t.sensitive)
      },
    },
  ]
}
