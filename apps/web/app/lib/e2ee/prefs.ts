// This device's encryption choices for an account, kept locally.
import { bool, jsonObject, jsonOr } from '../schema'
import { defineSetting } from '../settings'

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

export function parseE2eePrefs(raw: string | null): E2eePrefs {
  let data: Record<string, unknown> | null
  try {
    data = jsonOr(raw, jsonObject, null)
  } catch {
    return E2EE_PREFS
  }
  if (!data || data.v !== 1) return E2EE_PREFS
  const verifiedOnly = bool.parse(data.verifiedOnly)
  const backupAsked = bool.parse(data.backupAsked)
  const requireEncryptedCalls = bool.parse(data.requireEncryptedCalls)
  const search = bool.parse(data.search)
  const notifyText = bool.parse(data.notifyText)
  return {
    verifiedOnly: verifiedOnly.ok ? verifiedOnly.value : E2EE_PREFS.verifiedOnly,
    backupAsked: backupAsked.ok ? backupAsked.value : E2EE_PREFS.backupAsked,
    requireEncryptedCalls: requireEncryptedCalls.ok
      ? requireEncryptedCalls.value
      : E2EE_PREFS.requireEncryptedCalls,
    search: search.ok ? search.value : E2EE_PREFS.search,
    notifyText: notifyText.ok ? notifyText.value : E2EE_PREFS.notifyText,
  }
}

export const e2eePrefsValue = (p: E2eePrefs) => JSON.stringify({ v: 1, ...p })

export const e2eePrefsSetting = defineSetting<E2eePrefs, [string]>({
  scope: 'account',
  key: e2eePrefsKey,
  decode: parseE2eePrefs,
  encode: e2eePrefsValue,
})
