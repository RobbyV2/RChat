import type {
  ApplicationDevice,
  ApplicationSettings,
  ConnectedApplication,
  EncryptionChat,
} from '../api/gen'
import type { applicationChoices } from '../e2ee/applications'
import type { SiteSettings } from '../site_settings'

export function offersEncryptedAccess(
  site: Pick<SiteSettings, 'oauth_provider' | 'e2ee' | 'application_encrypted_access'>,
  app: ApplicationSettings
) {
  return (
    site.oauth_provider === true &&
    site.e2ee &&
    site.application_encrypted_access === true &&
    app.client_type === 'confidential' &&
    app.grant_types?.includes('authorization_code') === true
  )
}

export type ApplicationChoices = Awaited<ReturnType<typeof applicationChoices>>

// Only a person who can sign on this device can finish a review here. An
// unavailable device leaves the sealed request waiting on the other devices.
export type ChatSelection =
  { kind: 'deferred' } | { kind: 'blocked' } | { kind: 'ready'; groups: EncryptionChat[] }

export function chatSelection(
  choices: ApplicationChoices | null,
  selected: readonly string[],
  editing = false
): ChatSelection {
  if (!choices?.available) return { kind: 'deferred' }
  if (!editing && (choices.count >= choices.limit || !selected.length)) return { kind: 'blocked' }
  const ids = new Set(selected)
  const groups = choices.chats
    .filter(chat => ids.has(chat.group_id))
    .map(({ group_id }) => ({ group_id, channels: [] }))
  if (ids.size !== groups.length || new Set(groups.map(g => g.group_id)).size !== ids.size)
    return { kind: 'blocked' }
  return { kind: 'ready', groups }
}

export function reviewMatches(
  grant: Pick<ConnectedApplication, 'application' | 'e2ee_device_id' | 'encrypted_review_until'>,
  review: ApplicationDevice
) {
  if (
    grant.application.id !== review.application.id ||
    grant.application.name !== review.application.name ||
    grant.application.paused
  )
    return false
  if (review.chat_list)
    return grant.e2ee_device_id === review.keys.device_id && !review.review_until
  return (
    !grant.e2ee_device_id &&
    !!review.review_until &&
    grant.encrypted_review_until === review.review_until
  )
}
