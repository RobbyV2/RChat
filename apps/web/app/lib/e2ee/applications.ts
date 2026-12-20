// Application approvals are bound to the selected account for the whole round trip.
import type {
  ApplicationDevice,
  EncryptionApplication,
  EncryptionApplicationKeys,
  EncryptionChat,
} from '../api/gen'
import { sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { limitsOf } from '../instance_limits'
import type { RChatState } from '../store_types'
import { e2eeApi } from './api'

export async function applicationChoices(account: AccountSession) {
  return applicationChoicesOf(account.store.getState())
}

export function applicationChoicesOf({
  dms,
  e2ee,
  instance,
}: Pick<RChatState, 'dms' | 'e2ee' | 'instance'>) {
  const available = e2ee.device?.state === 'active' && e2ee.holdsKey && !e2ee.keyAlarm
  const chats = available
    ? dms.flatMap(dm => {
        const group = e2ee.dms[dm.id]
        return group && e2ee.groups[group]?.state === 'live'
          ? [{ group_id: group, dm_id: dm.id, peer: dm.other.username }]
          : []
      })
    : []
  return {
    available,
    count: e2ee.own.filter(device => device.kind === 'device' && device.state !== 'revoked').length,
    limit: limitsOf(instance).e2ee.devices_per_account,
    chats,
  }
}

export const reviewApplication = (account: AccountSession, grant: number) =>
  sendTo(account, e2eeApi.applicationDevice(grant))

async function sign(
  account: AccountSession,
  app: EncryptionApplication,
  keys: EncryptionApplicationKeys,
  seq: number,
  groups: EncryptionChat[]
) {
  const choices = await applicationChoices(account)
  if (!choices.available) throw new Error('Use an approved device to choose encrypted chats.')
  if (
    groups.some(
      group =>
        group.channels.length || !choices.chats.some(chat => chat.group_id === group.group_id)
    )
  )
    throw new Error('The list of encrypted chats changed. Choose the chats again.')
  const signed = await account.store.getState().e2eeCertifyApplication(keys, app, seq, groups)
  if (!signed.chat_list || signed.device_id !== keys.device_id)
    throw new Error('This device could not sign the chat list.')
  return { cert: signed.cert, chat_list: signed.chat_list }
}

export async function approveApplication(
  account: AccountSession,
  grant: number,
  app: EncryptionApplication,
  keys: EncryptionApplicationKeys,
  groups: EncryptionChat[]
) {
  if (!groups.length) throw new Error('Choose at least one encrypted chat.')
  const signed = await sign(account, app, keys, 1, groups)
  return sendTo(account, e2eeApi.registerApplication({ grant, keys, ...signed }))
}

export async function updateApplication(
  account: AccountSession,
  grant: number,
  current: ApplicationDevice,
  groups: EncryptionChat[]
) {
  if (!current.chat_list) throw new Error('Review the application before changing its chats.')
  const signed = await sign(
    account,
    current.application,
    current.keys,
    current.chat_list.list.seq + 1,
    groups
  )
  return sendTo(account, e2eeApi.updateApplication(grant, signed.chat_list))
}
