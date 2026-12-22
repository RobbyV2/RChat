export const LETTER_INBOX_TABS = ['Notifications', 'Letters'] as const
export type LetterInboxTab = (typeof LETTER_INBOX_TABS)[number]

export const isLetterInboxTab = (value: string): value is LetterInboxTab =>
  LETTER_INBOX_TABS.some(tab => tab === value)
