import { paletteCtx } from './actions/ctx'
import { allActions, isAvailable, onIdentity } from './actions/registry'
import type { AccountSession } from './client/session'
import { readLocal, writeLocal } from './instances'

const key = (account: AccountSession) => 'rchat_slash_tip:' + account.keys.exactAccount()

// Inspect only the first word on submit. A draft never enters the action registry.
export function slashTip(account: AccountSession, text: string) {
  const name = /^\/([\w-]+)(?:\s|$)/.exec(text)?.[1]?.toLowerCase()
  if (!name || readLocal(key(account)) === 'text') return null
  const ctx = paletteCtx(account.store.getState(), account)
  for (const registered of allActions()) {
    const action = onIdentity(registered, ctx)
    if (
      action.slash?.toLowerCase() !== name &&
      !(action.command && action.title.toLowerCase() === name)
    )
      continue
    if (isAvailable(action, ctx)) return '> ' + action.title
  }
  return null
}

export const sendSlashesAsText = (account: AccountSession) => writeLocal(key(account), 'text')
