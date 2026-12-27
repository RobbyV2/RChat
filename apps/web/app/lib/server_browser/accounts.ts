import { client } from '../client/client'
import { readToken } from '../client/credentials'
import type { HomeActor } from '../client/home_actors'
import { allowsAccountOrigin, watchHostedPolicy } from '../client/hosted_policy'
import { accountStorage } from '../client/keys'
import { createSavedSession, savedConnection } from '../client/saved_session'
import type { AccountSession } from '../client/session'
import { isClientHost } from '../instances'
import { accountLabel, instanceAddress, labelWith, notAName } from '../names'
import { built, type Live } from '../place/live'
import { stateLabels } from '../state_labels'
import { connected } from './offline'

const allowed = (origin: string) => !isClientHost(origin) && allowsAccountOrigin(origin)

function entry(origin: string, username: string) {
  return client.book
    .getState()
    .instances.find(instance => instance.origin === origin)
    ?.accounts.find(a => a.username === username)
}

// During replacement both sessions may be attached briefly. Never guess which
// one owns a row, or materialize a second session for a slot being retargeted.
function ownerOf(origin: string, username: string) {
  let found: AccountSession | undefined
  for (const account of client.live()) {
    if (account.conn.origin !== origin) continue
    const state = account.store.getState()
    if (state.me?.username !== username && account.credentialTarget !== username) continue
    if (
      found ||
      state.guest ||
      state.signedOut ||
      state.authExpired ||
      (state.me && state.me.username !== username) ||
      (account.credentialTarget !== undefined && account.credentialTarget !== username)
    )
      return null
    found = account
  }
  return found
}

// An active account can be memory-only. Where there is a saved credential,
// a removal or replacement in another tab invalidates the old cards immediately.
export function browserAccess({ row, account, peer }: HomeActor) {
  const { origin, username, local } = row
  const saved = username && entry(origin, username)
  const key = username && accountStorage(account.conn).token(username)
  const persisted = !!key && !!readToken(key)
  const current = () => {
    if (
      !username ||
      !key ||
      !saved ||
      row.status === 'Signed out' ||
      !allowed(origin) ||
      entry(origin, username)?.added !== saved.added ||
      ownerOf(origin, username) !== account
    )
      return false
    const state = account.store.getState()
    if (!state.token || state.me?.username !== username) return false
    const token = readToken(key)
    if ((persisted || token) && !state.token.same(token)) return false
    if (!peer) return local === null
    const identity = peer.useP2p.getState()
    return (
      state.settings.p2p &&
      local === peer.localId &&
      account.identities.get(local) === peer &&
      peer.isCurrent() &&
      identity.enabled &&
      identity.account === username &&
      !!identity.me &&
      (!row.ik || row.ik === identity.ik)
    )
  }
  return {
    current,
    select(fresh: () => boolean) {
      // Closing a dialog can retire the target session. Only show the exact
      // verified owner. Never fall back to the switcher's sign-in or restore flow.
      const from = client.shown()
      const intent = client.actorSelectionMark()
      if (!fresh()) return false
      from.store.getState().closeDialog()
      if (intent !== client.actorSelectionMark() || !fresh() || !client.show(account)) return false
      const selected = () => client.canWritePage(account) && fresh()
      if (!selected()) return false
      if (peer) {
        account.identities.show(peer)
        client.accounts.reconcile()
        if (!selected() || account.identities.viewed() !== peer) return false
        peer.p2p.openHome()
      } else account.identities.viewed()?.p2p.closeHome()
      return selected() && (!peer || account.identities.viewed() === peer)
    },
  }
}

export interface UnloadedAccount {
  key: string
  name: string
  unloaded: true
  load(): Promise<void>
}

const pending = new WeakMap<AccountSession, Promise<void>>()

// Unopened accounts contribute only a load button. The switcher may have
// created a parked session without ever reading /me, or none at all.
function choices(conceal: boolean) {
  const result: UnloadedAccount[] = []
  for (const { origin, accounts } of client.book.getState().instances) {
    if (!accounts.length || !allowed(origin)) continue
    const conn = client.live().find(a => a.conn.origin === origin)?.conn ?? savedConnection(origin)
    const keys = accountStorage(conn)
    for (const { username, added } of accounts) {
      const held = ownerOf(origin, username)
      if (held === null) continue
      const state = held?.store.getState()
      if (state?.me) continue
      const key = keys.token(username)
      const token = readToken(key)
      if (!token || (state?.token && !state.token.same(token))) continue
      const mark = held?.lifetime.sessionMark()
      const say = stateLabels({
        streamer: conceal || client.device.streamer || !!state?.streamer,
        profanityReady: state?.profanityReady ?? false,
        me: null,
      })
      const valid = () =>
        allowed(origin) && entry(origin, username)?.added === added && token.same(readToken(key))
      result.push({
        key: JSON.stringify([origin, username, null]),
        name: say.line(
          notAName('Account ' + (result.length + 1)),
          () => labelWith`${say(accountLabel(username))} · ${say(instanceAddress(origin))}`
        ),
        unloaded: true,
        async load() {
          if (!connected() || !valid() || mark?.aborted || ownerOf(origin, username) !== held)
            return
          const account = held ?? createSavedSession(origin, username)
          const before = account.lifetime.sessionMark()
          const current = () =>
            !before.aborted &&
            valid() &&
            ownerOf(origin, username) === account &&
            account.credentialTarget === username
          const now = account.store.getState()
          if (!current() || now.me || (now.token && !now.token.same(token))) return
          // No navigation, login flow, or fallback to a different saved user.
          let task = pending.get(account)
          if (!task) {
            task = now.bootstrap(false).finally(() => pending.delete(account))
            pending.set(account, task)
          }
          await task
          if (!current()) return
          const loaded = account.store.getState()
          if (loaded.me?.username !== username || !token.same(loaded.token))
            throw new Error('Could not load servers for this account.')
        },
      })
    }
  }
  return result
}

export function unloadedAccounts(conceal: boolean): Live<UnloadedAccount[]> {
  let revision = 0
  const get = built(
    () => [
      revision,
      client.live(),
      client.book.getState(),
      ...client.live().flatMap(account => {
        const s = account.store.getState()
        return [
          account.credentialTarget,
          s.me?.username,
          s.token,
          s.signedOut,
          s.authExpired,
          s.guest,
          s.streamer,
        ]
      }),
    ],
    () => choices(conceal)
  )
  return {
    get,
    subscribe(changed) {
      let stops: (() => void)[] = []
      const refresh = () => {
        revision++
        changed()
      }
      const bind = () => {
        stops.forEach(stop => stop())
        stops = client.live().map(account =>
          account.store.subscribe((s, prev) => {
            if (
              s.me !== prev.me ||
              s.token !== prev.token ||
              s.signedOut !== prev.signedOut ||
              s.authExpired !== prev.authExpired ||
              s.guest !== prev.guest ||
              s.streamer !== prev.streamer
            )
              changed()
          })
        )
      }
      bind()
      const registry = client.subscribe(() => {
        bind()
        changed()
      })
      const book = client.book.subscribe(changed)
      const policy = watchHostedPolicy(refresh)
      const storage = (event: StorageEvent) => {
        if (event.key === null || event.key.startsWith('rchat_token:')) refresh()
      }
      window.addEventListener('storage', storage)
      return () => {
        window.removeEventListener('storage', storage)
        registry()
        book()
        policy()
        stops.forEach(stop => stop())
      }
    },
  }
}
