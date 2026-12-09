import type { InboxKind } from './types'

const WORDS: Record<InboxKind, string> = {
  mention: 'mentioned you',
  reply: 'replied to you',
  reaction: 'reacted to your message',
  everyone: 'mentioned @everyone',
  here: 'mentioned @here',
  role: 'mentioned your role',
  friend_request: 'sent you a friend request',
  friend_accept: 'accepted your friend request',
}

// What someone did that notifies you, as the words after their name: in the inbox, a toast or a
// desktop notification, hosted and P2P. A reaction names its emoji and a role ping its role
// where they are known.
export const pingWords = (kind: InboxKind, emoji?: string | null, role?: string | null) => {
  if (kind === 'reaction' && emoji) return `reacted ${emoji} to your message`
  if (kind === 'role' && role) return `mentioned @${role}`
  return WORDS[kind]
}
