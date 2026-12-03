import type { ReplyPreference } from './api/gen'

// How someone asks to be answered: pinged by replies to their messages, or answered without a
// ping. Nothing chosen is `null`.
export type { ReplyPreference }

export const REPLY_PREFERENCES: readonly ReplyPreference[] = ['mention', 'no_mention']

// A preference as stored or received; anything else reads as none.
export const replyPreference = (v: unknown): ReplyPreference | null =>
  v === 'mention' || v === 'no_mention' ? v : null

// Whether a new reply starts with its ping on: as its author asked, else as the replier last
// chose (`own`).
export const startsMentioning = (asked: ReplyPreference | null, own: boolean) =>
  asked === null ? own : asked === 'mention'

// The preference a reply goes against, when it does.
export const overridden = (
  mention: boolean | null,
  asked: ReplyPreference | null
): ReplyPreference | null =>
  mention === null || asked === null || mention === (asked === 'mention') ? null : asked

// What the reply bar says while the reply goes against `asked`, after the author's name.
export const OVERRIDE_LINES = {
  mention: 'prefers to be mentioned in replies.',
  no_mention: 'prefers replies without a mention.',
} as const satisfies Record<ReplyPreference, string>

export type ReplyChoice = ReplyPreference | 'none'

export const REPLY_CHOICES = [
  { value: 'none', label: 'No preference' },
  { value: 'mention', label: 'Mention me' },
  { value: 'no_mention', label: "Don't mention me" },
] as const satisfies readonly { value: ReplyChoice; label: string }[]

export const REPLY_CHOICE_NOTES = {
  none: 'Replies ping you or not as the person replying chooses.',
  mention: 'Replies start with the ping on. Turning it off shows the person your preference.',
  no_mention: 'Replies start with the ping off. Turning it on shows the person your preference.',
} as const satisfies Record<ReplyChoice, string>

export const choiceOf = (asked: ReplyPreference | null): ReplyChoice => asked ?? 'none'

export const preferenceOf = (choice: ReplyChoice): ReplyPreference | null =>
  choice === 'none' ? null : choice
