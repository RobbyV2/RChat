// This device's encryption choices for an account, kept locally.
import { bool, jsonObject, jsonOr } from '../schema'
import { defineSetting } from '../settings'

export interface E2eePrefs {
  // Sends wait while a group holds an unverified account or an unapproved or blocked device.
  verifiedOnly: boolean
  // Turning on the key backup was offered once and put off.
  backupAsked: boolean
}

export const E2EE_PREFS: E2eePrefs = { verifiedOnly: false, backupAsked: false }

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
  return {
    verifiedOnly: verifiedOnly.ok ? verifiedOnly.value : E2EE_PREFS.verifiedOnly,
    backupAsked: backupAsked.ok ? backupAsked.value : E2EE_PREFS.backupAsked,
  }
}

export const e2eePrefsValue = (p: E2eePrefs) => JSON.stringify({ v: 1, ...p })

export const e2eePrefsSetting = defineSetting<E2eePrefs, [string]>({
  scope: 'account',
  key: e2eePrefsKey,
  decode: parseE2eePrefs,
  encode: e2eePrefsValue,
})
