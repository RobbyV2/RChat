import type { ServerView } from '../p2p/server'
import { NO_ABOUT } from '../server_about'
import type { AccountSession } from '../client/session'
import { me } from './fixtures'

export function createPeerFixture(account: AccountSession, username: string) {
  account.store.setState(s => ({
    me: me(username),
    guest: false,
    settings: { ...s.settings, p2p: true },
  }))
  Object.assign(account.store.getInitialState(), account.store.getState())
  account.identities.setAccount(username)
  return account.identities.get()!
}

export const peerServerView = (
  id: string,
  owner: string,
  over: Partial<ServerView> = {}
): ServerView => ({
  id,
  rules: 4,
  name: 'Book club',
  color: null,
  about: NO_ABOUT,
  memberList: { hide: false, roles: null, channels: [] },
  colors: { banner: null, name: null },
  features: {},
  join: { mode: 'invite', listed: false, pw: null },
  pause: null,
  fileKeep: 0,
  hooks: [],
  outHooks: [],
  hooksManaged: false,
  visitors: { bridges: [], read: false, chat: false, voice: false, members: true },
  bridgesIn: [],
  frames: [],
  me: 'join',
  joining: false,
  owner,
  owners: [owner],
  perms: 0,
  rank: [Infinity, ''],
  roles: [],
  categories: [],
  separators: [],
  everyone: 0,
  history: 'shared',
  profiles: 'all',
  changeProfile: true,
  profile: {},
  profileLock: { locked: false },
  store: { on: false, earlier: false },
  system: { ch: null, join: true, leave: true },
  systemPick: null,
  channels: [],
  members: [],
  online: 0,
  joined: 1,
  chans: {},
  seq: 0,
  gap: false,
  full: false,
  readOnly: null,
  voice: {},
  mods: [],
  reached: [],
  reapply: [],
  joinWait: null,
  conflict: false,
  syncing: null,
  checkpoint: null,
  upgraded: false,
  disputed: false,
  next: null,
  prev: null,
  carry: null,
  migrateDiff: null,
  ...over,
})
