import { canOpenLetters } from './letters/navigation'
import { policyOf } from './policy'
import type { RChatState } from './store_types'

// Only offer the hosted page after site and account settings arrive. The feed
// checks individual readers separately, including the viewer's preferences.
export function feedAvailable(s: RChatState) {
  if (!s.settingsLoaded || s.policyPending || s.streamer || s.signedOut || s.authExpired)
    return false
  const site = s.settings
  if (site.profile_posts !== true || site.social_feed !== true) return false
  if (s.guest) return site.guests_enabled && site.guest_posts === true && site.public_posts === true
  const caps = policyOf(s)?.values
  return !!s.me && caps?.profile_posts !== false && caps?.social_feed !== false
}

// Both navigation surfaces follow Home's rendering order. A peer place can
// cover the whole hosted panel without discarding the page underneath.
export function selectedHomePage(s: RChatState) {
  if (!s.home || s.view) return null
  if (s.lettersOpen && canOpenLetters(s)) return 'letters'
  if (s.feedOpen && feedAvailable(s)) return 'feed'
  if (s.serverBrowser && s.me && !s.guest) return 'servers'
  return 'home'
}
