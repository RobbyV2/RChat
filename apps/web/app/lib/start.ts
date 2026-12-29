import { storedCredential } from './client/credentials'
import { accountStorage } from './client/keys'
import { awaitingInstance, readLocal } from './instances'
import { client } from './client/client'
import { AVATARS_KEY, AVATAR_MOTION_KEY, STREAMER_KEY, THEME_KEY, keptTheme } from './theme/device'
import { parseAnimateMode } from './avatar_motion'
import { parseAvatarMode } from './avatar_setting'

// The streamer mode kept in this browser, or null when nothing is readable.
const keptStreamer = () => {
  const kept = readLocal(STREAMER_KEY)
  return kept === null ? null : kept === '1'
}

// What this device draws for people, as kept in this browser; null when nothing is readable.
const keptAvatarMode = () => {
  const kept = readLocal(AVATARS_KEY)
  return kept === null ? null : parseAvatarMode(kept)
}

// Puts the kept theme, streamer mode or avatar choice in place; with nothing kept, this tab's
// stays (Black, off and pictures at first).
export const restoreTheme = (account = client.shown()) => {
  client.device.applyAppearance({ theme: keptTheme() ?? account.store.getState().theme })
}
export const restoreStreamer = (account = client.shown()) => {
  const st = account.store.getState()
  const motion = readLocal(AVATAR_MOTION_KEY)
  client.device.applyAppearance({
    streamer: keptStreamer() ?? st.streamer,
    avatarMode: keptAvatarMode() ?? st.avatarMode,
    animateMode: motion === null ? st.animateMode : parseAnimateMode(motion),
  })
}

// Device choices belong to the page. The individual account services watch their own keys.
export function watchDevicePreferences() {
  const device = client.device
  const changed = ({ key, oldValue, newValue }: StorageEvent) => {
    if (key === STREAMER_KEY) {
      const streamer = keptStreamer()
      // Two quick choices in another tab may already have restored the original value.
      // Respect that override without replaying an older, possibly less private value.
      const toggled = oldValue != null && newValue != null && oldValue !== newValue
      if (streamer !== null && (streamer !== device.streamer || toggled))
        device.applyAppearance({ streamer }, toggled)
    } else if (key === AVATARS_KEY) {
      const avatarMode = keptAvatarMode()
      if (avatarMode !== null && avatarMode !== device.avatarMode)
        device.applyAppearance({ avatarMode })
    } else if (key === AVATAR_MOTION_KEY) {
      const raw = readLocal(AVATAR_MOTION_KEY)
      if (raw === null) return
      const animateMode = parseAnimateMode(raw)
      if (animateMode !== device.animateMode) device.applyAppearance({ animateMode })
    } else if (key === THEME_KEY) {
      const theme = keptTheme()
      if (theme !== null && theme !== device.theme) device.applyAppearance({ theme })
    }
  }
  window.addEventListener('storage', changed)
  return () => window.removeEventListener('storage', changed)
}

// A session kept in this browser for this connection: a token or a guest visit.
export const keptSession = (conn = client.shown().conn, target?: string | null) =>
  !!(
    storedCredential(conn, client.book.getState(), target) ||
    (typeof target !== 'string' && readLocal(accountStorage(conn).key('rchat_guest')))
  )

// The first step of every app page: a session of this tab or kept in this browser starts, an
// invite, config link, hosted profile or public post can open signed out. Other links go to `toLogin`.
export const startApp = async (toLogin: () => void, account = client.shown()) => {
  const st = account.store.getState()
  // Apply the device theme before opening a direct link or restoring a session.
  restoreTheme(account)
  restoreStreamer(account)
  if (awaitingInstance(account.conn)) {
    toLogin()
    return
  }
  if (!st.token && !st.guest && !keptSession(account.conn, account.credentialTarget)) {
    if (st.syncInvite() || st.syncConfigLink() || st.syncProfilePost()) await st.loadSettings()
    else toLogin()
    return
  }
  await st.bootstrap()
}
