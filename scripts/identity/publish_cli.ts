// Run scripts/identity/publish_cli.sh. Only the external services are simulated.
// The source uses a real RChat server, account session and public visibility checks.
import assert from 'node:assert/strict'
import { chmod, writeFile } from 'node:fs/promises'
import { networkInterfaces } from 'node:os'
import { resolve } from 'node:path'
import { withSite, type Site } from './instance'
import {
  fixture,
  plain,
  receive,
  requests,
  room,
  secrets,
  send,
  sender,
  state,
  title,
  who,
} from './publish_services'

assert.equal(process.pid, 1, 'Use scripts/identity/publish_cli.sh')
assert.deepEqual(Object.keys(networkInterfaces()), ['lo'])
const binary = process.env.RCHAT_CLI_BIN
assert(binary)
const local = {
  hostname: '127.0.0.1',
  port: 0,
  tls: { cert: Bun.file('server.pem'), key: Bun.file('server.key') },
}
const reads: { path: string; auth: boolean; status: number }[] = []
let upstream: string
let session: string
const source = Bun.serve({
  ...local,
  async fetch(request) {
    const { pathname, search } = new URL(request.url)
    const headers = new Headers(request.headers)
    headers.delete('host')
    headers.delete('content-length')
    headers.set('accept-encoding', 'identity')
    const response = await fetch(upstream + pathname + search, {
      method: request.method,
      headers,
      body: request.method === 'GET' ? undefined : await request.arrayBuffer(),
      redirect: 'error',
    })
    const bytes = await response.arrayBuffer()
    if (pathname.endsWith('/auth/login') && response.ok) {
      session = JSON.parse(new TextDecoder().decode(bytes)).token
    }
    if (request.method === 'GET') {
      const authorization = headers.get('authorization')
      if (authorization && authorization !== 'Bearer ' + session)
        return new Response(null, { status: 401 })
      reads.push({ path: pathname, auth: !!authorization, status: response.status })
    }
    return new Response(bytes, { status: response.status, headers: response.headers })
  },
})

const phrase = crypto.randomUUID()
const body = 'An update from the garden & café'
const destination = Bun.serve({
  ...local,
  fetch: receive,
  error: () => new Response(null, { status: 400 }),
})

const args = [binary, '--instance', source.url.origin, '--data-dir', resolve('account')]
const env = { HOME: process.cwd(), RCHAT_CLI_KEYSTORE: 'passphrase' }

// Service the real terminal prompts. Never log the transcript, even on failure.
async function command(site: Site, words: string[], answer?: string, before?: () => Promise<void>) {
  let output = ''
  const decoder = new TextDecoder()
  const terminal = new Bun.Terminal({
    data(_, bytes) {
      output += decoder.decode(bytes, { stream: true })
    },
  })
  try {
    const child = Bun.spawn([...args, ...words], {
      terminal,
      env: { ...env, SSL_CERT_FILE: resolve('ca.pem') },
    })
    const timeout = setTimeout(() => child.kill('SIGKILL'), 45_000)
    let exited = false
    const done = child.exited.then(code => {
      exited = true
      return code
    })
    try {
      let offset = 0
      async function prompt(label: string) {
        while (!exited && !output.includes(label, offset)) await Bun.sleep(10)
        if (!output.includes(label, offset)) return false
        offset = output.length
        return true
      }
      const prompts = [['Local passphrase  ', phrase]]
      if (words[0] === 'account') {
        prompts.push(['Repeat local passphrase  ', phrase], ['Password  ', site.password])
      }
      for (const [label, value] of prompts) {
        if (!(await prompt(label))) break
        const echo = 8
        while (!exited && terminal.localFlags & echo) await Bun.sleep(10)
        assert(!exited && !(terminal.localFlags & echo), 'Secret prompt did not disable echo')
        terminal.write(value + '\n')
      }
      let prompted = false
      if (answer !== undefined && (await prompt('Type ' + words[1] + ' to send'))) {
        assert(output.includes('Preview'), 'Confirmation preceded the preview')
        assert.equal(requests.length, 0, 'Destination contacted before confirmation')
        prompted = true
        await before?.()
        terminal.write(answer + '\n')
      }
      const code = await done
      assert(!child.signalCode, 'CLI timed out or terminated unexpectedly')
      for (const secret of [phrase, site.password, ...Object.values(secrets), plain, session]) {
        assert(!secret || !output.includes(secret), 'CLI disclosed a credential')
      }
      return { code, prompted, output }
    } finally {
      clearTimeout(timeout)
      if (!exited) child.kill()
      await child.exited
    }
  } finally {
    terminal.close()
  }
}

async function run(site: Site) {
  upstream = site.base
  const alice = await site.register('alice')
  const bob = await site.register('bob')
  const post = async (token: string, audience: string, body: string) =>
    (await site.api<{ id: number }>('/me/posts', 'POST', token, { audience, body })).id
  const id = await post(alice, 'public', body)
  const own = '/users/alice/posts/' + id
  const link = source.url.origin + own + '/'
  fixture.text = body + '\n\n' + link
  await site.api(own, 'GET', undefined, undefined, 200)
  const privateId = await post(alice, 'private', 'Private draft')
  const otherId = await post(bob, 'public', 'Other author')

  // The test CA is trusted only by the subprocesses that receive SSL_CERT_FILE.
  const probe = ['--guest', 'api', 'instance']
  const untrusted = Bun.spawn([...args, ...probe], {
    env: { ...env, SSL_CERT_FILE: resolve('other.pem') },
    stdout: 'ignore',
    stderr: 'ignore',
  })
  assert.notEqual(await untrusted.exited, 0)
  assert.equal(reads.length, 0, 'The CLI accepted an untrusted leaf certificate')
  const login = await command(site, ['account', 'login', 'alice', '--no-device'])
  assert(
    login.code === 0 && session && login.output.includes('Signed in.'),
    'Local HTTPS login failed'
  )
  console.log('Ephemeral CA, genuine HTTPS account login and guest-visible source passed.')

  const file = (name: string, data: string) => writeFile(name, data, { mode: 0o600 })
  await file('matrix.key', secrets.matrix)
  await file('xmpp.key', secrets.xmpp)
  await file('video.key', secrets.video)
  await file(
    'publish.toml',
    `
[destinations.social]
protocol = "mastodon"
endpoint = "${destination.url.origin}"
secret_file = "${resolve('mastodon.key')}"

[destinations.chat]
protocol = "matrix"
endpoint = "${destination.url.origin}"
sender = "${sender}"
room = "${room}"
secret_file = "${resolve('matrix.key')}"

[destinations.direct]
protocol = "xmpp"
endpoint = "${destination.url.origin}/http-bind"
sender = "writer@example.org"
recipient = "sam@example.net/phone"
secret_file = "${resolve('xmpp.key')}"

[destinations.films]
protocol = "peertube"
endpoint = "${destination.url.origin}"
channel = 7
secret_file = "${resolve('video.key')}"
`
  )

  async function publish(
    name: string,
    post: number,
    answer?: string,
    before?: () => Promise<void>
  ) {
    requests.length = 0
    reads.length = 0
    const words = ['publish', name, String(post), '--config', resolve('publish.toml')]
    if (answer !== undefined) words.push('--send')
    return command(site, words, answer, before)
  }
  function checked(path = own) {
    assert.deepEqual(
      reads.filter(r => r.path.endsWith(path)).map(r => [r.auth, r.status]),
      [
        [true, 200],
        [false, 200],
      ],
      'Expected successful author and anonymous reads of the same post'
    )
  }
  function beforeSend(path = own) {
    checked(path)
    reads.length = 0
    return Promise.resolve()
  }

  // A preview or a cancelled send must work before the token file exists.
  const preview = await publish('social', id)
  assert(
    preview.code === 0 &&
      preview.output.includes('Preview') &&
      preview.output.includes(body) &&
      preview.output.includes(link),
    'Missing preview'
  )
  checked()
  assert.equal(requests.length, 0)
  const wrong = await publish('social', id, 'chat')
  assert(wrong.prompted && wrong.code === 10)
  assert.equal(requests.length, 0)
  for (const rejected of [privateId, otherId]) {
    const attempt = await publish('social', rejected, 'social')
    assert(attempt.code !== 0 && !attempt.prompted)
    assert(!attempt.output.includes('Private draft') && !attempt.output.includes('Other author'))
    assert.equal(requests.length, 0)
  }
  console.log('Preview, wrong confirmation, private post and other author sent nothing.')

  await file('mastodon.key', secrets.social)
  const guests = (guest_posts: boolean) => site.api('/me/social', 'PATCH', alice, { guest_posts })
  const revoked = await publish('social', id, 'social', async () => {
    await beforeSend()
    await guests(false)
  })
  assert(revoked.prompted && revoked.code !== 0)
  assert(reads.some(r => !r.auth && r.path.endsWith(own) && r.status === 404))
  assert.equal(requests.length, 0)
  await guests(true)
  const edit = (body: string) => site.api('/me/posts/' + id, 'PATCH', alice, { body })
  const changed = await publish('social', id, 'social', async () => {
    await beforeSend()
    await edit('Changed while reviewing')
  })
  assert(changed.prompted && changed.code === 7)
  checked()
  assert.equal(requests.length, 0)
  await edit(body)
  await chmod('mastodon.key', 0o644)
  assert.notEqual((await publish('social', id, 'social')).code, 0)
  assert.equal(requests.length, 0)
  await chmod('mastodon.key', 0o600)
  console.log(
    'Guest access revoked, post edited during review, or unsafe credential permissions blocked delivery.'
  )

  const status = await publish('social', id, 'social', beforeSend)
  assert(status.code === 0 && status.prompted)
  checked()
  assert.deepEqual(requests, ['POST /api/v1/statuses'])
  console.log('Mastodon received one public status after confirmation and fresh source checks.')

  for (const mode of ['redirect', 'encrypted']) {
    fixture.mode = mode
    const result = await publish('chat', id, 'chat', beforeSend)
    checked()
    assert(result.prompted && result.code !== 0)
    assert.deepEqual(
      requests,
      mode === 'redirect' ? ['GET ' + who] : ['GET ' + who, 'GET ' + state]
    )
  }
  fixture.mode = 'normal'
  const chat = await publish('chat', id, 'chat', beforeSend)
  checked()
  assert(chat.prompted && chat.code === 0)
  assert.equal(requests.length, 3)
  assert.deepEqual(requests.slice(0, 2), ['GET ' + who, 'GET ' + state])
  assert(requests[2].startsWith('PUT ' + send))
  console.log(
    'Matrix refused a redirect and an encrypted room, then sent once to a joined plain-text room.'
  )

  const declined = await publish('direct', id, '', beforeSend)
  assert(declined.prompted && declined.code === 10)
  assert.equal(requests.length, 0)
  for (const [scenario, count] of [
    ['anonymous', 1],
    ['wrong-account', 4],
    ['normal', 6],
  ] as const) {
    fixture.mode = scenario
    const result = await publish('direct', id, 'direct', beforeSend)
    checked()
    assert(result.prompted)
    assert.equal(result.code === 0, scenario === 'normal')
    assert.deepEqual(requests, Array(count).fill('POST /http-bind'))
  }
  console.log(
    'XMPP stopped on cancellation, anonymous-only auth and a mismatched sender, then sent one BOSH chat.'
  )

  const form = new FormData()
  form.append('file', Bun.file('clip.webm', { type: 'video/webm' }), 'private-original-name.webm')
  const upload = await fetch(site.base + '/api/v1/media', {
    method: 'POST',
    headers: { authorization: 'Bearer ' + alice },
    body: form,
    redirect: 'error',
  })
  assert.equal(upload.status, 200, 'RChat video upload failed')
  const video = await site.api<{ id: number; media: { mime: string; revision: string } }>(
    '/me/posts',
    'POST',
    alice,
    {
      audience: 'public',
      body: title,
      media_upload: (await upload.json()).id,
    }
  )
  assert.equal(video.media.mime, 'video/webm')
  const path = '/users/alice/posts/' + video.id
  fixture.video = title + '\n\n' + source.url.origin + path + '/'
  const download = () => reads.filter(r => r.path.endsWith(path + '/media'))
  async function reviewVideo() {
    assert.equal(download().length, 0, 'Media downloaded before confirmation')
    await beforeSend(path)
  }
  const cancel = await publish('films', video.id, '', reviewVideo)
  assert(cancel.prompted && cancel.code === 10)
  assert.equal(requests.length, 0)
  assert.equal(download().length, 0)
  for (const mode of ['unowned', 'normal']) {
    fixture.mode = mode
    const result = await publish('films', video.id, 'films', reviewVideo)
    checked(path)
    assert(result.prompted)
    assert.equal(result.code === 0, mode === 'normal')
    assert.deepEqual(
      download().map(r => [r.auth, r.status]),
      [[false, 200]]
    )
    const expected = ['GET /api/v1/users/me']
    if (mode === 'normal') expected.push('POST /api/v1/videos/upload', 'GET /api/v1/videos/23')
    assert.deepEqual(requests, expected)
  }
  console.log(
    'PeerTube stopped on cancellation and an unowned channel, then received the exact public WebM and verified the upload.'
  )
}

try {
  await withSite(run, {
    env: {
      APP_MODE: 'api-only',
      SSL_CERT_FILE: resolve('ca.pem'),
      PUBLIC_URL: source.url.origin,
      PROFILE_VISIBILITY: 'everyone',
      GUESTS_ENABLED: 'true',
      PEERJS_BUILTIN: 'false',
    },
  })
} finally {
  await source.stop(true)
  await destination.stop(true)
}
