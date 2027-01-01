import { createMailbox } from '../inbox/runtime'
import { createAccountCounts } from './account_counts'
import { createStore } from 'zustand/vanilla'
import type { AdminConfig } from '../types'
import { createChannelEdit } from '../channel_edit'
import { createApiDoc } from '../api_console'
import { createTextPreviews } from '../code'
import { createHomeStore } from '../home_store'
import { createIceCache } from '../ice'
import { createInboxSources } from '../inbox_source'
import { createMediaSrc } from '../media_src'
import { createPalettePrefs } from '../palette_store'
import { createPaletteIndexer } from '../palette_sync'
import { P2pManager } from '../p2p'
import { createRelayBook } from '../relays'
import { createInviteUpdates } from '../invite'
import { sessionStore, type StorageLike } from '../instances'
import { createInviteCache } from '../remote_invite'
import { createRtc } from '../rtc'
import { sendTo } from '../asks'
import { postRoomGuest } from '../guest_chat'
import { createViewing } from '../viewing'
import { createRoomVisits, roomTarget, type RoomVisits } from '../visit/room_visits'
import { RoomVoiceSeat } from '../visit/room_voice'
import { createChatStore } from '../store'
import { accountPushRules } from '../push_rules'
import { sessionLifetime } from '../slices/ctx'
import { lookup, shareOrigin, type InstanceConnection } from '../instances'
import { client } from './client'
import { P2pIdentities } from './p2p_identities'
import { AccountTabLock } from './tab_lock'
import { KeyScope } from './keys'
import { time } from '../platform/time'
import { deviceMic } from '../mic'
import { VoiceDevices } from '../voice_devices'
import { micGate } from '../mic_gate'
import { hostedSfu } from '../sfu/hosted'
import { shareSource } from '../screen_share'
import { limitsOf } from '../instance_limits'
import { keepRenewed } from '../trust/renewal'
import { ops } from '../api/gen'

export type AccountId = string

export type AccountMode = 'shown' | 'live' | 'lite' | 'parked'
export class AccountSession {
  mode: AccountMode = 'shown'
  socketAllowed = true
  // The clock and timers everything in this account runs on.
  readonly time = time()
  readonly counts = createAccountCounts(this)
  readonly identities = new P2pIdentities(this)
  readonly channelEdit = createChannelEdit()
  // The server's config view for the admin page, and why it is not here when it could not be
  // loaded: the instance has none (`absent`), or the request was refused (`error`).
  readonly adminConfig = createStore<{
    config: AdminConfig | null
    trouble?: { absent: true } | { error: unknown } | null
  }>(() => ({ config: null }))
  readonly renderKey = client.nextSessionKey()
  readonly textPreviews = createTextPreviews()
  readonly tabLock = new AccountTabLock(() => client.shown() === this)
  readonly deliveryLock = new AccountTabLock(
    () => client.shown() === this,
    undefined,
    'rchat-delivery:'
  )
  readonly keys: KeyScope
  readonly lifetime = sessionLifetime()
  readonly store: ReturnType<typeof createChatStore>
  readonly home: ReturnType<typeof createHomeStore>
  readonly palettePrefs: ReturnType<typeof createPalettePrefs>
  private readonly stopPushRules: () => void
  private readonly stopTrust: () => void
  readonly indexer: ReturnType<typeof createPaletteIndexer>
  readonly inbox: ReturnType<typeof createInboxSources>
  readonly mailbox: ReturnType<typeof createMailbox>
  readonly apiDoc: ReturnType<typeof createApiDoc>
  readonly ice: ReturnType<typeof createIceCache>
  readonly relays: ReturnType<typeof createRelayBook>
  private devices: { origin: string; user: string | null; choices: VoiceDevices } | null = null

  get voiceDevices() {
    const user = this.username
    const origin = this.conn.origin
    if (this.devices?.user !== user || this.devices.origin !== origin) {
      const choices = new VoiceDevices(user ? { conn: this.conn, user } : null)
      this.devices = { origin, user, choices }
    }
    return this.devices.choices
  }

  readonly mic = deviceMic(micGate, () => this.voiceDevices)
  readonly rtc: ReturnType<typeof createRtc>
  readonly files: P2pManager
  readonly media: ReturnType<typeof createMediaSrc>
  readonly inviteUpdates = createInviteUpdates()
  readonly handoff: StorageLike
  readonly invites: ReturnType<typeof createInviteCache>
  // The published P2P servers this profile reads from outside.
  readonly rooms: RoomVisits
  // A guest's seat in the voice of a published P2P server.
  readonly roomVoice: RoomVoiceSeat

  constructor(
    readonly conn: InstanceConnection,
    readonly viewing = createViewing(conn),
    readonly discovery = lookup(),
    public credentialTarget?: string | null
  ) {
    // Signed-out links can finish signing in during a handoff. Keep the slot that wrote
    // each pending value until it is consumed, even if the username has changed.
    const pending = new Map<string, string>()
    const pendingKey = (key: string) => JSON.stringify([conn.origin, key])
    const slotFor = (key: string) => {
      if (this.isHome) return conn.scoped(key)
      const slot = pending.size ? pending.get(pendingKey(key)) : undefined
      return slot ?? `${key}@${conn.origin}/${this.username ?? `~guest/${this.renderKey}`}`
    }
    this.handoff = {
      getItem: key => sessionStore.getItem(slotFor(key)),
      setItem: (key, value) => {
        const slot = slotFor(key)
        if (!this.isHome && !this.username) pending.set(pendingKey(key), slot)
        sessionStore.setItem(slot, value)
      },
      removeItem: key => {
        sessionStore.removeItem(slotFor(key))
        if (pending.size) pending.delete(pendingKey(key))
      },
    }
    this.keys = new KeyScope(conn, () => this.username)
    this.ice = createIceCache(conn, () => this.id)
    const screen = shareSource(() => limitsOf(this.store?.getState().instance ?? null).screen_share)
    this.rtc = createRtc(
      conn,
      this.ice,
      micGate,
      this.mic,
      screen,
      hostedSfu(conn, this.ice, () => ({
        me: this.username,
        sfuOn: this.store?.getState().settings.sfu === true,
      }))
    )
    this.relays = createRelayBook(this.ice)
    this.files = new P2pManager(conn, this.ice, this.relays, micGate, this.mic, screen)
    this.media = createMediaSrc(this)
    this.invites = createInviteCache(this)
    this.rooms = createRoomVisits({
      send: request => sendTo(this, request),
      follow: publications => conn.ws.followRooms(publications),
      storageKey: () => conn.scoped(`rchat_room_follows:${this.username ?? '~guest'}`),
      viewing: this.viewing,
      target: (id, c) => roomTarget(this.username, id, c, conn),
      post: (id, ch, content) => postRoomGuest(this, id, ch, { content }),
    })
    this.roomVoice = new RoomVoiceSeat({
      account: this,
      mic: this.mic,
      send: msg => conn.ws.sendRoomVoice(msg),
      name: () => this.store.getState().guestVoiceName,
      ice: () => Promise.resolve(this.ice.config()),
    })
    this.store = createChatStore(this)
    conn.trust.account = () => this.username
    this.stopTrust = keepRenewed(this)
    this.stopPushRules = accountPushRules(this)
    this.home = createHomeStore(this)
    this.palettePrefs = createPalettePrefs(this)
    this.indexer = createPaletteIndexer(this)
    this.inbox = createInboxSources(this)
    this.mailbox = createMailbox(this)
    this.apiDoc = createApiDoc(this)
    this.store.bindMedia()
    client.attach(this)
  }

  get isHome() {
    return this.conn.isHome
  }

  disposeSideStores() {
    this.stopTrust()
    this.roomVoice.dispose()
    this.stopPushRules()
    this.mailbox.dispose()
    this.deliveryLock.stop()
    this.tabLock.stop()
    this.identities.dispose()
    this.indexer.dispose()
    this.palettePrefs.dispose()
    this.home.dispose()
    this.inbox.dispose()
    this.apiDoc.dispose()
    this.media.clear()
    this.files.dispose()
    this.rtc.dispose()
    this.relays.dispose()
    this.ice.dispose()
  }

  private get username() {
    return this.store.getState().me?.username ?? null
  }

  get id(): AccountId {
    return `${this.username ?? '~guest'}@${this.conn.host}`
  }

  get shareOrigin() {
    return shareOrigin(undefined, undefined, this.conn)
  }

  get api() {
    return this.conn.api
  }

  offlineBulkMessages(
    scope: string,
    before: number | undefined,
    limit: number,
    signal: AbortSignal
  ) {
    return this.api.call(ops.bulk_messages, {
      path: { scope },
      query: { before, limit },
      signal,
    })
  }

  offlineDms(cursor: string | null, signal: AbortSignal) {
    return this.api.listDms(cursor, 50, undefined, signal)
  }

  offlineMedia(id: string, server: string | undefined, signal: AbortSignal, max: number) {
    return this.api.mediaBlob(id, server, signal, max)
  }
}
