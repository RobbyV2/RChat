import { QUIET_MS, words } from './estimate'
import { solverLabel, type PuzzleSpeed, type SolverPath } from './pick'
import type { Check } from './checks'

// What the screens say about checks and tokens. Never a number of tries.

// A check shows once it is expected to take, or has taken, longer than a moment.
export const checkShown = (check: Check, now: number): boolean =>
  check.estimateMs >= QUIET_MS || now - check.startedAt >= QUIET_MS

// What is left of a running check, from its estimate and how far it got.
export const leftMs = (check: Check, now: number): number => {
  const spent = Math.max(0, now - check.startedAt)
  if (check.progress > 0.05) return Math.max(0, spent / check.progress - spent)
  return Math.max(0, check.estimateMs - spent)
}

// "about 4 seconds", short: "about 4 s".
export const shortWords = (ms: number): string =>
  words(ms)
    .replace(/^(about \d+) seconds?$/, '$1 s')
    .replace(/^(about \d+) minutes?$/, '$1 min')

// "Checking this device, about 4 s", and with more than one account, the account it is for
// between the two parts ("Checking this device for alice2, about 4 s").
export const checkLine = (
  check: Check,
  now: number,
  accounts: number
): { account: string | null; rest: string } => ({
  account: accounts > 1 ? check.account : null,
  rest: `, ${shortWords(leftMs(check, now))}`,
})

export const CHECK_LEAD = 'Checking this device'

export const PAUSED_LINE = "Paused. This account can't load new things until the check finishes."

export interface TokenView {
  wanted: boolean
  expiresAt: number | null
  serverNow: number
}

// The account's token in the settings: how long it is valid for, or why there is none.
export const tokenLine = ({ wanted, expiresAt, serverNow }: TokenView): string => {
  if (!wanted) return 'Not needed on this instance'
  if (expiresAt === null || expiresAt * 1000 <= serverNow) return 'None yet'
  const ms = expiresAt * 1000 - serverNow
  const hours = Math.floor(ms / 3_600_000)
  if (hours >= 1) return `Valid for ${hours} hour${hours === 1 ? '' : 's'}`
  const minutes = Math.max(1, Math.floor(ms / 60_000))
  return `Valid for ${minutes} minute${minutes === 1 ? '' : 's'}`
}

// After the instance's address: "chat.example.com asks apps to solve a short puzzle to use it."
export const ASK_AFTER = ' asks apps to solve a short puzzle to use it.'

// "The last check took 0.4 s on this device."
export const lastCheckLine = (ms: number | null): string | null => {
  if (ms === null) return null
  const shown = ms < 10_000 ? (ms / 1000).toFixed(1) : String(Math.round(ms / 1000))
  return `The last check took ${shown} s on this device.`
}

export const solverLine = (path: SolverPath | null): string | null =>
  path === null ? null : `Solver: ${solverLabel(path)}`

export const SPEED_LABELS: Record<PuzzleSpeed, string> = {
  'all-but-one': 'Use all cores but one',
  half: 'Use half the cores',
  one: 'Use one core',
}

export const slowTitle = (ms: number) => `This check takes ${words(ms)} on this device.`

// The proxy banner, around the instance's address twice.
export const PROXY_PARTS = [
  'Something in front of ',
  ' is checking browsers and blocks this app. Open ',
  ' in a browser once, or ask its operator to let the app through.',
] as const
