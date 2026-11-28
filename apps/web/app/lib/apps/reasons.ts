import { LIMIT_ROWS, type LimitKey } from './limits'
import { reason, refusal, type Refusal } from '../refusal'

export type { Reason, ReasonKind, Refusal } from '../refusal'
export {
  capacity,
  conflict,
  invalid,
  invalidLine,
  locked,
  notFound,
  offAccount,
  offApp,
  offServer,
  offSite,
  rate,
  unavailable,
} from '../refusal'

// An author's words, cut at 200 characters.
const words = (text: string) => [...text].slice(0, 200).join('')

export const appConflict = (app: string, text: string): Refusal =>
  refusal('That already exists.', reason('conflict', { app, text: words(text) }))

// The author's words travel only in `reason.text`; `error` is always this line.
export const APP_ERROR = 'Refused by the app.'

export const fromApp = (app: string, text: string): Refusal =>
  refusal(APP_ERROR, reason('app', { app, text: words(text) }))

export const cliLine = (r: Refusal): string =>
  r.reason?.kind === 'app' ? `${r.reason.app} says: ${r.reason.text}` : r.error

export const limit = (
  key: LimitKey,
  used: string,
  cap: string,
  setBy: 'operator' | 'owner' | 'author' = 'operator'
): Refusal => {
  const r = LIMIT_ROWS.find(x => x.key === key)!
  const who =
    setBy === 'author'
      ? 'This app sets it; the server owner can ask its author.'
      : setBy === 'owner' && r.who !== 'operator'
        ? 'The server owner set it and can raise it up to the site limit.'
        : 'The site admin can raise it.'
  return refusal(
    `${r.what}: ${used} of ${cap}. ${who}`,
    reason('limit', { control: r.env.toLowerCase(), used, cap, who: setBy })
  )
}
