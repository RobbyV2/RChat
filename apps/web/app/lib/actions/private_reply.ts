import { Copy, X } from 'lucide-react'
import { copyText } from '../clipboard'
import type { Action, ActionCtx } from './types'

const replyOf = ({ target, via }: ActionCtx) =>
  via === 'menu' && target.kind === 'private_reply' && !target.lifetime.aborted ? target : null

const reply = { scope: 'message', targets: ['private_reply'], secret: true } as const

export const privateReplyActions: Action[] = [
  {
    ...reply,
    id: 'private_reply_copy_text',
    title: 'Copy text',
    icon: Copy,
    available: ctx => !!replyOf(ctx)?.text.trim(),
    run: ctx => {
      const target = replyOf(ctx)
      if (target) void copyText(target.text, 'Copied', ctx.acct)
    },
  },
  {
    ...reply,
    id: 'private_reply_dismiss',
    title: 'Dismiss',
    icon: X,
    available: ctx => replyOf(ctx) !== null,
    run: ctx => replyOf(ctx)?.dismiss(),
  },
]
