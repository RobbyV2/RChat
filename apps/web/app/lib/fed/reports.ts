import type { LetterNode } from '../letters/types'
import { isHomeHost, parseQualified } from '../qualified'
import { serviceWorks, type HostStatus } from './status'

export interface ForwardChoice {
  forward: boolean
  scope: 'message' | 'earlier'
  include_note: boolean
}

export const LOCAL_ONLY: ForwardChoice = { forward: false, scope: 'message', include_note: false }

export const LETTER_HOLD_NOTICE =
  'Your instance keeps a copy of letters you send to other instances so moderators can check reports. The default is 30 days, even if you delete the letters or your account.'

export const canForward = (host: string | null, status: HostStatus | null) =>
  !!host && status?.host === host && serviceWorks(status, 'reports')

// Bare To/Cc addresses on an incoming Letter refer to the author's instance.
// A blind recipient knows about their own copy even when not named in To/Cc.
export function onlyLocalRecipient(
  node: Pick<LetterNode, 'via' | 'to' | 'cc'>,
  home: string,
  username: string
) {
  if (node.via === 'author' || node.via === 'chain') return false
  const local = [...node.to, ...node.cc]
    .map(parseQualified)
    .filter(a => a.host && isHomeHost(a.host, home))
  const me = username.toLowerCase()
  return (
    (node.via === 'bcc' || local.some(a => a.name.toLowerCase() === me)) &&
    local.every(a => a.name.toLowerCase() === me)
  )
}

export const receiptLine = (state: string) =>
  state === 'received'
    ? 'The other instance received your report.'
    : state === 'failed'
      ? 'The other instance could not receive your report. Your local report is still filed.'
      : 'Your report is queued for the other instance.'
