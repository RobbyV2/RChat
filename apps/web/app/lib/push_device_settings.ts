import { randomHex } from './bytes'
import { bool, jsonOr, lit, obj, str } from './schema'
import { defineSetting } from './settings'

export const deviceHandle = /^[a-f0-9]{32}$/
const fields = obj({
  v: lit(1),
  id: str().refine(s => deviceHandle.test(s), 'device ID'),
  enabled: bool,
  dismissed: bool,
  previews: bool,
  sound: bool,
  removing: bool,
})

export interface PushDevice {
  v: 1
  id: string
  enabled: boolean
  dismissed: boolean
  previews: boolean
  sound: boolean
  removing: boolean
}

export const devicePush = defineSetting<PushDevice | null, [string, string]>({
  scope: 'device',
  key: (origin, username) => 'rchat_push:' + JSON.stringify([origin, username]),
  decode: raw => jsonOr(raw, fields, null),
  encode: value => value && JSON.stringify(value),
})

export const newPushDevice = (): PushDevice => ({
  v: 1,
  id: randomHex(16),
  enabled: false,
  dismissed: false,
  previews: false,
  sound: true,
  removing: false,
})

// The old worker can receive an in-flight delivery. Rotate its handle before
// asynchronous cleanup so an immediate new sign-in can never reuse that scope.
export function releasePushRegistration(origin: string, username: string) {
  const previous = devicePush.read(origin, username)
  if (!previous) return null
  const disabled = newPushDevice()
  disabled.dismissed = previous.dismissed || previous.enabled || previous.removing
  if (!devicePush.write(disabled, origin, username)) devicePush.clear(origin, username)
  return previous.id
}
