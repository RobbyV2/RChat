// This device's encryption choices for an account, kept locally.
import { bool, obj, orElse } from '../schema'
import { defineSetting, versioned } from '../settings'

export interface E2eePrefs {
  // Sends wait while a group holds an unverified account or an unapproved or blocked device.
  verifiedOnly: boolean
  // Turning on the key backup was offered once and put off.
  backupAsked: boolean
  // DM calls never fall back to plain: a plain switch can only be left.
  requireEncryptedCalls: boolean
  // Opened encrypted messages join this device's search, in memory only.
  search: boolean
  // Notifications of encrypted messages show their opened text, not only that one came.
  notifyText: boolean
}

export const E2EE_PREFS: E2eePrefs = {
  verifiedOnly: false,
  backupAsked: false,
  requireEncryptedCalls: false,
  search: false,
  notifyText: false,
}

export const e2eePrefsKey = (username: string) => `rchat_e2ee_prefs:${username}`

const e2eePrefsCodec = versioned<E2eePrefs>(
  1,
  obj({
    verifiedOnly: orElse(bool, E2EE_PREFS.verifiedOnly),
    backupAsked: orElse(bool, E2EE_PREFS.backupAsked),
    requireEncryptedCalls: orElse(bool, E2EE_PREFS.requireEncryptedCalls),
    search: orElse(bool, E2EE_PREFS.search),
    notifyText: orElse(bool, E2EE_PREFS.notifyText),
  }),
  p => ({ ...p }),
  E2EE_PREFS
)
export const parseE2eePrefs = e2eePrefsCodec.decode
export const e2eePrefsValue = e2eePrefsCodec.encode

export const e2eePrefsSetting = defineSetting<E2eePrefs, [string]>({
  scope: 'account',
  key: e2eePrefsKey,
  ...e2eePrefsCodec,
})
