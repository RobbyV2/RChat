// Run with scripts/federation.sh to start two independent HTTPS instances.
import assert from 'node:assert/strict'
import { networkInterfaces } from 'node:os'
import { resolve } from 'node:path'
import { caller } from './load/pow'
import type {
  ApiErrorBody,
  ApAccount,
  ApAccounts,
  ApFeed,
  AuthResp,
  CreatedServer,
  FedHosts,
  HeldRoomPage,
  InstanceInfo,
  Message,
  Partners,
  ProfilePost,
  RemoteServers,
  RemoteProfilePosts,
  ServerDetail,
  SocialPolicy,
} from '../apps/web/app/lib/api/gen'

assert.equal(process.pid, 1, 'Run scripts/federation.sh in a fresh network namespace')
assert.deepEqual(Object.keys(networkInterfaces()), ['lo'])
const binary = process.env.RCHAT_SERVER
assert(binary, 'Set RCHAT_SERVER to the server binary')
const ca = resolve('ca.pem')

type Client = ReturnType<typeof client>
type Site = {
  base: string
  host: string
  register(name: string, password?: string): Promise<Client>
}
type Pair = { a: Site; b: Site; alice: Client; bob: Client; carol: Client }

async function until(description: string, check: () => Promise<boolean>) {
  const end = Date.now() + 45_000
  do {
    if (await check()) return
    await Bun.sleep(500)
  } while (Date.now() < end)
  throw Error('Timed out waiting for ' + description)
}

function client(base: string, token?: string) {
  const transport = caller(base, token)
  return async <T>(path: string, method = 'GET', body?: unknown, status?: number): Promise<T> => {
    const response = await transport.send(
      '/api/v1' + path,
      {
        method,
        body: body === undefined ? undefined : JSON.stringify(body),
        headers: { 'content-type': 'application/json' },
      },
      body
    )
    if (status === undefined ? !response.ok : response.status !== status) {
      const reason = (await response.json().catch(() => null)) as ApiErrorBody | null
      throw Error(
        `${method} ${base}${path} returned ${response.status} ${reason?.error ?? ''} ${reason?.reason?.kind ?? ''}`
      )
    }
    return response.json() as Promise<T>
  }
}

async function withSite(host: string, address: string, run: (site: Site) => Promise<void>) {
  const base = 'https://' + host
  const server = Bun.spawn([binary], {
    cwd: resolve(host),
    env: {
      HOST: address,
      SERVER_PORT: '443',
      PUBLIC_URL: base,
      APP_MODE: 'api-only',
      TLS_CERT_FILE: 'cert.pem',
      TLS_KEY_FILE: 'key.pem',
      SSL_CERT_FILE: ca,
      DATABASE_URL: 'site.db',
      ENCRYPTION_KEYS_FILE: 'keys',
      FEATURE_FED: 'on',
      FEATURE_FED_SERVERS_HOLD: 'listed',
      FEATURE_ACTIVITYPUB: 'on',
      PROFILE_VISIBILITY: 'everyone',
      FEATURE_ONBOARDING: 'off',
      AUTH_REGISTRATION: 'open',
      POW_WORK_SIGNIN: '4096',
      POW_WORK: '4096',
      RUST_LOG: 'warn',
    },
    stdout: 'inherit',
    stderr: 'inherit',
  })
  try {
    await until(host + ' readiness', async () => {
      assert.equal(server.exitCode, null, host + ' exited during startup')
      const reply = await fetch(base + '/api/ready', { redirect: 'error' }).catch(error => {
        if (error.code !== 'ECONNREFUSED') throw error
      })
      await reply?.body?.cancel()
      return !!reply?.ok
    })
    const register = async (username: string, password: string = crypto.randomUUID()) => {
      const { token } = await client(base)<AuthResp>('/auth/register', 'POST', {
        username,
        password,
        avatar_kind: 'identicon',
      })
      assert(token)
      return client(base, token)
    }
    await run({ base, host, register })
  } finally {
    server.kill('SIGTERM')
    await server.exited
  }
}

async function publicRead<T>(url: string, status = 200): Promise<T> {
  const accept = new URL(url).pathname.startsWith('/ap/')
    ? 'application/activity+json'
    : 'application/json'
  const response = await fetch(url, { redirect: 'error', headers: { accept } })
  assert.equal(response.status, status, url)
  return response.json() as Promise<T>
}

async function verifyPeer(peer: Site, owner: Client) {
  const info = await publicRead<InstanceInfo>(peer.base + '/.well-known/rchat')
  assert.equal(info.host, peer.host)
  assert.equal(info.fed?.endpoint, peer.base + '/fed/')
  assert.equal(info.jwks_uri, peer.base + '/.well-known/jwks.json')
  const { keys } = await publicRead<{ keys: { kid: string }[] }>(info.jwks_uri)
  const { items } = await owner<FedHosts>('/admin/fed/hosts')
  const host = items.find(h => h.host === peer.host)
  assert(
    host?.keys.some(k => k.call_key && k.proven && keys.some(published => published.kid === k.kid))
  )
}

async function shared({ a, b, alice, bob, carol }: Pair, password: string) {
  const room = await alice<CreatedServer>('/servers', 'POST', { name: 'archive', notices: false })
  const local = '/channels/' + room.channels[0].id + '/messages'
  const history = await alice<Message>(local, 'POST', { content: 'Before sharing' })
  const policy = '/servers/archive/federation'
  const partners = policy + '/partners'
  const reauth = { password }
  const offer = { host: b.host, reauth }
  const refused = await alice<ApiErrorBody>(partners, 'POST', offer, 403)
  assert.equal(refused.reason?.kind, 'host_not_allowed')
  const links = [
    [alice, b.host],
    [bob, a.host],
  ] as const
  for (const [account, host] of links) {
    await account('/admin/fed/policies/' + host, 'PUT', {
      service: 'servers.hold',
      kind: 'host',
      policy: 'allow',
    })
  }
  // Refresh signed capabilities only after both sites have approved the new service.
  for (const [account, host] of links) {
    await account('/admin/fed/hosts/' + host + '/actions', 'POST', { action: 'retry' })
  }
  await alice(policy, 'PATCH', { members_in: 'listed' })
  await alice(policy + '/hosts/' + b.host, 'PUT', { list: 'allow' })
  await bob('/remote/' + a.host + '/servers/archive/join', 'POST', {})
  await alice(partners, 'POST', offer)
  const copies = async () => (await bob<HeldRoomPage>('/admin/fed/rooms')).items
  await until('shared room and partner', async () => {
    const home = (await alice<Partners>(partners)).items[0]
    assert.notEqual(home?.state, 'refused')
    const copy = (await copies())[0]
    return home?.state === 'live' && copy?.state === 'live'
  })
  const copy = (await copies())[0]
  assert.equal(copy.home, a.host)
  assert.equal(copy.original, room.name)
  const server = '/servers/' + encodeURIComponent(copy.server)
  const mirror = await bob<ServerDetail>(server)
  const remote = '/channels/' + mirror.channels[0].id + '/messages'
  await until('shared history', async () =>
    (await bob<Message[]>(remote)).some(
      m => m.content === history.content && m.author.username === 'alice@' + a.host
    )
  )
  await carol(remote, 'GET', undefined, 404)
  const reply = await bob<Message>(remote, 'POST', { content: 'From the partner copy' })
  await until('partner reply on the original', async () =>
    (await alice<Message[]>(local)).some(
      m => m.content === reply.content && m.author.username === 'bob@' + b.host
    )
  )
  await alice(partners + '/' + b.host, 'DELETE', { reauth })
  await until('partner removal', async () => (await copies())[0].state === 'stopped')
  console.log('Listed-only shared room, history, access checks, partner reply and removal passed')
}

async function exchange(a: Site, b: Site) {
  const password = crypto.randomUUID()
  const alice = await a.register('alice', password)
  const bob = await b.register('bob')
  const carol = await b.register('carol')
  const sites = { a, b, alice, bob, carol }
  await chat(sites)
  await shared(sites, password)
  await profiles(sites)
  await activityPub(sites)
}

async function chat({ a, b, alice, bob, carol }: Pair) {
  const room = await alice<CreatedServer>('/servers', 'POST', { name: 'chat', public_read: false })
  const remote = '/remote/' + a.host
  const join = remote + '/servers/chat/join'
  const policy = '/servers/chat/federation'
  assert.equal((await bob<ApiErrorBody>(join, 'POST', {}, 403)).reason?.kind, 'server_closed')
  await alice(policy, 'PATCH', { members_in: 'listed' })
  assert.equal((await bob<ApiErrorBody>(join, 'POST', {}, 403)).reason?.kind, 'server_lists_only')
  await alice(policy + '/hosts/' + b.host, 'PUT', { list: 'allow' })
  const joined = await bob<ServerDetail>(join, 'POST', {})
  assert.equal(joined.channels[0].id, room.channels[0].id)
  const messages = '/channels/' + room.channels[0].id + '/messages'
  const hello = await alice<Message>(messages, 'POST', { content: 'Hello from Alice' })
  const read = await bob<Message[]>(remote + messages)
  assert.equal(read.find(m => m.id === hello.id)?.content, hello.content)
  const reply = await bob<Message>(remote + messages, 'POST', { content: 'Hello from Bob' })
  const received = (await alice<Message[]>(messages)).find(m => m.id === reply.id)
  assert.equal(received?.content, reply.content)
  assert.equal(received?.author.username, 'bob@' + b.host)
  await verifyPeer(b, alice)
  await verifyPeer(a, bob)
  const admin = '/admin/fed/hosts/' + a.host + '/actions'
  await bob(admin, 'POST', { action: 'block' })
  assert.equal(
    (await bob<ApiErrorBody>(remote + messages, 'GET', undefined, 403)).reason?.kind,
    'host_not_allowed'
  )
  assert.equal((await bob<RemoteServers>('/remote')).items[0].state, 'blocked_here')
  await bob(admin, 'POST', { action: 'unblock' })
  await bob(admin, 'POST', { action: 'retry' })
  assert((await bob<Message[]>(remote + messages)).some(m => m.id === hello.id))
  await carol(remote + messages, 'GET', undefined, 404)
  await carol(remote + messages, 'POST', { content: 'No access' }, 404)
  await bob(remote + '/servers/chat/members/@me', 'DELETE')
  await bob(remote + messages, 'GET', undefined, 404)
  console.log(
    'Signed Hello, remote admission, two-way chat, site block/recovery, account isolation and leave passed'
  )
}

async function profiles({ a, alice, bob, carol }: Pair) {
  const nativePage = '/profile-posts/remote/' + a.host + '/alice'
  const old = await alice<ProfilePost>('/me/posts', 'POST', {
    body: 'On the home profile only',
    audience: 'public',
  })
  await alice('/me/privacy', 'PATCH', { profile_remote: 'everyone' })
  const native = await alice<ProfilePost>('/me/posts', 'POST', {
    body: 'For RChat readers',
    audience: 'public',
    remote: true,
  })
  const profile = await bob<RemoteProfilePosts>(nativePage)
  assert.equal(profile.host, a.host)
  assert.deepEqual(
    profile.posts.map(p => p.body),
    [native.body]
  )
  await bob(nativePage + '/follow', 'PUT', { account: profile.account })
  assert((await bob<RemoteProfilePosts>(nativePage)).following)
  assert.equal((await carol<RemoteProfilePosts>(nativePage)).following, false)
  await alice('/me/privacy', 'PATCH', { profile_remote: 'nobody' })
  await bob(nativePage, 'GET', undefined, 404)
  await bob(nativePage + '/follow', 'DELETE')
  await alice('/me/privacy', 'PATCH', { profile_remote: 'everyone' })
  await alice('/me/posts/' + native.id, 'PATCH', { remote: false })
  await bob(nativePage, 'GET', undefined, 404)
  await alice('/me/posts/' + old.id, 'PATCH', { remote: true }, 400)
  console.log('Native profile publication, follow isolation and withdrawal passed')
}

async function activityPub({ a, b, alice, bob, carol }: Pair) {
  const admin = '/admin/fed/hosts/' + a.host + '/actions'
  const old = await alice<ProfilePost>('/me/posts', 'POST', {
    body: 'Before opting in',
    audience: 'public',
  })
  const actor = a.base + '/ap/users/alice'
  const handle = 'alice@' + a.host
  const finger = a.base + '/.well-known/webfinger?resource=' + encodeURIComponent('acct:' + handle)
  const consent = { activitypub: true, activitypub_publish: true, activitypub_receive: true }
  const discover = '/activitypub/discover'
  const follow = '/activitypub/follow'
  const feed = '/activitypub/feed'
  await publicRead(finger, 404)
  await publicRead(actor, 404)
  await bob(discover, 'POST', { handle }, 404)
  await bob('/me/social', 'PATCH', consent)
  await bob(discover, 'POST', { handle }, 404)
  await alice('/me/social', 'PATCH', consent)
  const record = await publicRead<{ links: { rel: string; href: string }[] }>(finger)
  assert.equal(record.links.find(l => l.rel === 'self')?.href, actor)
  const who = await publicRead<{ id: string; inbox: string; publicKey: { owner: string } }>(actor)
  assert.equal(who.id, actor)
  assert.equal(who.inbox, actor + '/inbox')
  assert.equal(who.publicKey.owner, actor)
  const unsigned = await fetch(who.inbox, {
    method: 'POST',
    redirect: 'error',
    headers: { 'content-type': 'application/activity+json' },
    body: JSON.stringify({
      id: b.base + '/ap/users/bob/activities/unsigned',
      type: 'Follow',
      actor: b.base + '/ap/users/bob',
      object: actor,
      to: [actor],
    }),
  })
  assert.equal(unsigned.status, 401)
  await unsigned.body?.cancel()
  const account = await bob<ApAccount>(discover, 'POST', { handle })
  assert.equal(account.id, actor)
  assert.equal(account.following, 'none')
  assert.equal((await bob<ApAccount>(follow, 'POST', { actor, follow: true })).following, 'pending')
  await until('signed Follow and Accept', async () =>
    (await bob<ApAccounts>('/activitypub/accounts')).accounts.some(
      p => p.id === actor && p.following === 'accepted'
    )
  )
  console.log('ActivityPub consent, WebFinger, unsigned refusal and signed Follow/Accept passed')
  await alice('/me/posts/' + old.id, 'PATCH', { activitypub: true }, 400)
  await alice('/me/posts', 'POST', { body: 'Private', audience: 'private', activitypub: true }, 400)
  await publicRead(a.base + '/ap/posts/' + old.id, 404)
  const post = await alice<ProfilePost>('/me/posts', 'POST', {
    body: 'To ActivityPub readers',
    audience: 'public',
    activitypub: true,
  })
  const id = a.base + '/ap/posts/' + post.id
  const note = await publicRead<{ id: string; attributedTo: string }>(id)
  assert.equal(note.id, id)
  assert.equal(note.attributedTo, actor)
  const delivered = async (text: string) => {
    const { posts } = await bob<ApFeed>(feed)
    return (
      posts.length === 1 &&
      posts[0].id === id &&
      posts[0].author.id === actor &&
      posts[0].body === text
    )
  }
  await until('signed Create', () => delivered(post.body))
  await bob(admin, 'POST', { action: 'block_in' })
  assert.deepEqual((await bob<ApFeed>(feed)).posts, [])
  await bob(admin, 'POST', { action: 'unblock' })
  assert(await delivered(post.body))
  await carol('/me/social', 'PATCH', consent)
  assert.deepEqual((await carol<ApFeed>(feed)).posts, [])
  const edit = await alice<ProfilePost>('/me/posts/' + post.id, 'PATCH', {
    body: 'An updated note',
  })
  await until('signed Update', () => delivered(edit.body))
  await alice('/me/posts/' + post.id, 'DELETE')
  await publicRead(id, 404)
  await until('signed Delete', async () => !(await bob<ApFeed>(feed)).posts.length)
  console.log('ActivityPub per-post consent, signed Create/Update/Delete and feed isolation passed')
  const revoked = await alice<SocialPolicy>('/me/social', 'PATCH', { activitypub: false })
  assert.equal(revoked.activitypub_publish, false)
  assert.equal(revoked.activitypub_receive, false)
  await publicRead(finger, 404)
  await publicRead(actor, 404)
  await bob(discover, 'POST', { handle }, 404)
  await alice(
    '/me/posts',
    'POST',
    { audience: 'public', body: 'No publication', activitypub: true },
    403
  )
  await bob('/me/social', 'PATCH', { activitypub_receive: false })
  await bob(feed, 'GET', undefined, 404)
  assert.equal((await bob<ApAccount>(follow, 'POST', { actor, follow: false })).following, 'none')
  console.log('ActivityPub author and reader opt-out and follow cleanup passed')
}

await withSite('garden.test', '198.20.0.17', a =>
  withSite('orchard.test', '198.20.0.18', b => exchange(a, b))
)
