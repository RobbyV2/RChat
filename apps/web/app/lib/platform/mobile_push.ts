import { deviceHandle } from '../push_device_settings'
import type { ReadMark } from '../lists'
import type { MobileApplications } from '../api/gen'
import { inShell, invoke, mobileOs, type Invoke } from './desktop'

type Provider = 'apns' | 'fcm'
export type { MobileApplications }
interface Installed {
  provider: Provider
  application: string | null
}
export const nativePushShell = () => inShell() && mobileOs() !== null
const command = (name: string) => 'plugin:rchat-push|' + name

export async function installedPush(call: Invoke = invoke): Promise<Installed | null> {
  const out = await call<Installed>(command('application')).catch(() => null)
  return out &&
    (out.provider === 'apns' || out.provider === 'fcm') &&
    typeof out.application === 'string'
    ? out
    : null
}

export function matchingMobile(app: Installed | null, services?: MobileApplications | null) {
  return !!app?.application && services?.[app.provider] === app.application
}
export async function mobileSubscription(
  device: string,
  services: MobileApplications | null | undefined,
  call: Invoke = invoke
) {
  const app = await installedPush(call)
  if (!deviceHandle.test(device) || !app?.application || !matchingMobile(app, services))
    throw new Error('This site has not enabled notifications for the installed mobile app.')
  const { token } = await call<{ token: string }>(command('token'), { device })
  if (!token) throw new Error('The mobile notification service did not return a device token.')
  return {
    provider: app.provider,
    application: app.application,
    token,
    label: app.provider === 'fcm' ? 'Android app' : 'iOS app',
  }
}
export async function mobileDisplay(
  device: string,
  enabled: boolean,
  sound: boolean,
  call: Invoke = invoke
) {
  if (!deviceHandle.test(device)) return
  // Older shells require the previews field. Native notifications use the generic body.
  await call(command('display'), { settings: { device, enabled, previews: false, sound } })
}
export async function mobileRead(
  device: string,
  reads: Record<string, ReadMark>,
  call: Invoke = invoke
) {
  if (!deviceHandle.test(device)) return
  const scopes = Object.fromEntries(
    Object.entries(reads)
      .filter(([key, mark]) => /^[cdt]\d+$/.test(key) && mark.lastRead > 0)
      .map(([key, mark]) => [key, mark.lastRead])
  )
  if (Object.keys(scopes).length) await call(command('read'), { marks: { device, scopes } })
}
export async function takeMobileOpen(call: Invoke = invoke) {
  const click = await call<{ device?: string | null; path?: string | null }>(
    command('take_open')
  ).catch(() => null)
  if (
    !click?.device ||
    !deviceHandle.test(click.device) ||
    typeof click.path !== 'string' ||
    click.path.length > 1024 ||
    !click.path.startsWith('/') ||
    click.path.startsWith('//')
  )
    return null
  return '#' + new URLSearchParams({ 'push-device': click.device, to: click.path }).toString()
}
