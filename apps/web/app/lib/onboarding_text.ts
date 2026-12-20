// The words for what a member has left before they are let in into a server.
import { time } from './platform/time'

const left = (readyAt: unknown, now: number) => {
  if (typeof readyAt !== 'number') return ''
  const secs = Math.max(0, readyAt - Math.floor(now / 1000))
  const days = Math.floor(secs / 86_400)
  const hours = Math.floor((secs % 86_400) / 3600)
  const minutes = Math.ceil((secs % 3600) / 60)
  const part = (n: number, one: string) => `${n} ${one}${n === 1 ? '' : 's'}`
  if (days > 0) return hours > 0 ? `${part(days, 'day')} ${part(hours, 'hour')}` : part(days, 'day')
  if (hours > 0) return part(hours, 'hour')
  return part(Math.max(1, minutes), 'minute')
}

// One line for an item of `missing` (as the shared rules list them), or null for a kind this
// version doesn't know.
export const missingLine = (m: Record<string, unknown>, now = time().now()): string | null => {
  switch (m.kind) {
    case 'held':
      return 'A moderator has to let you in'
    case 'account_age':
      return `Your account needs to be older. ${left(m.ready_at, now)} to go.`
    case 'member_time':
      return `You need to be in the server a little longer. ${left(m.ready_at, now)} to go.`
    case 'backup_phrase':
      return 'Set a backup phrase for your account'
    case 'sso':
      return 'Sign in with single sign-on once'
    case 'totp':
      return 'Turn on two-factor'
    case 'pow':
      return "Prove you're not a bot"
    case 'rules':
      return 'Agree to the rules'
    case 'questions':
      return 'Answer the questions'
    case 'application':
      return 'Fill in the application'
    case 'approval':
      return 'Waiting for a moderator'
    default:
      return null
  }
}
