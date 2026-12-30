import { logActions } from '../command_log/actions'
import { client } from '../client/client'
import { adminActions } from './admin'
import { cardActions } from './cards'
import { channelActions } from './channel'
import { placeLinkActions } from './place_links'
import { ctxFor } from './ctx'
import { dmActions, dmListActions } from './dm'
import { e2eeActions } from './e2ee'
import { fedActions } from './fed'
import { reminderActions } from './reminders'
import { fileActions } from './file'
import { pictureActions } from './picture'
import { privateReplyActions } from './private_reply'
import { mailRowActions } from './mail_rows'
import { folderActions } from './folder'
import { friendActions } from './friends'
import { railAccountActions } from './rail_account'
import { visitedRoomActions } from './visit'
import { globalActions, goActions } from './global'
import { guestVoiceMenuActions } from './guest_voice'
import { headerActions } from './header'
import { hereActions } from './here'
import { maskedActions } from './masked'
import { memberActions } from './member'
import { itemFor } from './menu'
import { embedActions, messageActions } from './message'
import { p2pChatActions } from './p2p_chat'
import { p2pContactActions } from './p2p_contact'
import { p2pServerActions } from './p2p_server'
import { placeActions } from './place'
import { roleActions } from './role'
import { scheduledActions } from './scheduled'
import { defineAction } from './registry'
import { selectionActions } from './selection'
import { serverActions } from './server'
import { settingsActions } from './settings'
import { trustActions } from './trust'
import { voiceActions } from './voice'
import { webhookActions } from './webhook'

let registered = false

// The app's own actions, once. The palette lists them in this order.
export const registerAppActions = () => {
  if (registered) return
  registered = true
  for (const list of [
    selectionActions,
    goActions,
    placeActions,
    globalActions,
    railAccountActions,
    visitedRoomActions,
    friendActions,
    folderActions,
    settingsActions,
    trustActions,
    memberActions,
    adminActions,
    fedActions,
    dmActions,
    dmListActions,
    messageActions,
    privateReplyActions,
    mailRowActions,
    embedActions,
    fileActions,
    pictureActions,
    serverActions,
    roleActions,
    channelActions,
    placeLinkActions,
    cardActions,
    voiceActions,
    webhookActions,
    guestVoiceMenuActions,
    headerActions,
    hereActions,
    p2pContactActions,
    p2pServerActions,
    p2pChatActions,
    maskedActions,
    scheduledActions,
    e2eeActions,
    reminderActions,
    logActions,
  ])
    for (const a of list) defineAction(a)
}

// The home menus' "Mark all as read" row (`mark_all_read`), for a signed-in account.
export const markAllReadItem = (acct = client.shown()) => {
  registerAppActions()
  return itemFor('mark_all_read', ctxFor(acct.store.getState(), { kind: 'home' }, 'menu', acct))!
}
