import type { AccountSession } from '../client/session'
import { pluginAction, validName } from '../inbox/program'

// Only a trusted host registers endpoints, after checking the installation, manifest and
// user consent. It owns the sandbox and the installation's existing permissions. No plugin
// receives the account, the inbox, a reusable permission, or any of the rule's variables.
export interface InboxEndpoint {
  plugin: string
  action: string
  label: string
  allowed(): boolean
  notify(event: 'inbox.match', signal: AbortSignal): Promise<void>
}

export interface PluginReceipt {
  readonly id: string
  readonly label: string
}

interface Registration {
  receipt: PluginReceipt
  allowed(): boolean
  notify: InboxEndpoint['notify']
  lifetime: AbortController
}

const hosts = new WeakMap<AccountSession, Map<string, Registration>>()

export function registerInboxAction(account: AccountSession, endpoint: InboxEndpoint) {
  const { plugin, action, label } = endpoint
  const id = plugin + '.' + action
  if (
    !pluginAction(id) || !/^[a-z][a-z0-9_-]*$/.test(action) || !validName(label) ||
    !account.store.getState().me || account.store.getState().guest || !endpoint.allowed()
  ) throw new Error('Inbox action unavailable')
  const registry = hosts.get(account) ?? new Map<string, Registration>()
  if (registry.size >= 64 || registry.has(id)) throw new Error('Inbox action unavailable')
  hosts.set(account, registry)
  const session = account.lifetime.sessionMark()
  const owner = account.store.getState().me?.username
  const registration: Registration = {
    receipt: Object.freeze({ id, label }),
    lifetime: new AbortController(),
    allowed: () => {
      const s = account.store.getState()
      return !session.aborted && !!s.me && s.me.username === owner && !s.guest && !s.streamer &&
        endpoint.allowed()
    },
    notify: endpoint.notify.bind(endpoint),
  }
  registry.set(id, registration)
  const revoke = () => {
    if (registry.get(id) === registration) registry.delete(id)
    registration.lifetime.abort()
    session.removeEventListener('abort', revoke)
  }
  session.addEventListener('abort', revoke, { once: true })
  return revoke
}

export function inboxActionOf(account: AccountSession, id: string) {
  try {
    const registration = hosts.get(account)?.get(id)
    return registration?.allowed() ? registration.receipt : null
  } catch {
    return null
  }
}

export async function invokeInboxAction(
  account: AccountSession, receipt: PluginReceipt, signal: AbortSignal
): Promise<boolean> {
  try {
    const registration = hosts.get(account)?.get(receipt.id)
    if (!registration || registration.receipt !== receipt || !registration.allowed()) return false
    const stop = AbortSignal.any([registration.lifetime.signal, signal])
    if (stop.aborted) return false
    await registration.notify('inbox.match', stop)
    return !stop.aborted
  } catch {
    return false
  }
}
