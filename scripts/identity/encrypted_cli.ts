// On Unix, build server and rchat-cli and run bun scripts/identity/encrypted_cli.ts.
// Override the binaries with RCHAT_SERVER, RCHAT_CLI_BIN and RCHAT_CLI_FIXTURE_BIN.
import assert from 'node:assert/strict'
import { mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import type {
  ConnectedApplication,
  DeviceState,
  Directory,
  DmGroup,
  EncryptionApplicationKeys,
  RegisteredApplication,
  TokenResponse,
} from '../../apps/web/app/lib/api/gen'
import { freePort, withSite, type Site } from './instance'
import { decision, redirect } from './provider'
import { pkcePair, randomToken } from './rp/oidc'

const localPhrase = randomToken()

// The CLI intentionally refuses redirected input. Drive its normal prompts
// through a PTY. Never include the transcript or a password in a failure.
async function command(
  site: Site,
  dir: string,
  args: string[],
  answers: [string, string][],
  success: string
) {
  let output = ''
  const decoder = new TextDecoder()
  const terminal = new Bun.Terminal({
    data(_term, chunk) {
      output += decoder.decode(chunk, { stream: true })
    },
  })
  const binary = resolve(process.env.RCHAT_CLI_BIN ?? 'target/debug/rchat-cli')
  try {
    const child = Bun.spawn(
      [binary, '--instance', site.base, '--data-dir', join(dir, 'alice'), ...args],
      {
        terminal,
        cwd: dir,
        env: { HOME: dir, RCHAT_CLI_KEYSTORE: 'passphrase' },
      }
    )
    let exited = false
    const result = child.exited.then(code => {
      exited = true
      return code
    })
    const timer = setTimeout(() => child.kill(), 60_000)
    try {
      let offset = 0
      const prompts: [string, string][] = [['Local passphrase  ', localPhrase]]
      if (args[0] === 'account' && args[1] === 'login') {
        prompts.push(['Repeat local passphrase  ', localPhrase])
      }
      for (const [prompt, answer] of [...prompts, ...answers]) {
        while (!output.includes(prompt, offset) && !exited) await Bun.sleep(20)
        assert(output.includes(prompt, offset), 'Missing prompt ' + prompt)
        // The prompt can arrive just before the terminal disables ECHO.
        if (answer === site.password || answer === localPhrase) {
          const ECHO = 0x0008
          while (terminal.localFlags & ECHO && !exited) await Bun.sleep(10)
          assert.equal(terminal.localFlags & ECHO, 0, 'Password prompt must disable echo')
        }
        offset = output.length
        terminal.write(answer + '\n')
      }
      assert.equal(await result, 0, 'CLI command failed')
      assert(!output.includes(site.password), 'Password echoed')
      assert(!output.includes(localPhrase), 'Passphrase echoed')
      assert(output.includes(success), 'Expected ' + success)
      return output
    } finally {
      clearTimeout(timer)
      if (!exited) child.kill()
      await child.exited
    }
  } finally {
    terminal.close()
  }
}

async function fixture(site: Site, dir: string, client: string) {
  const child = Bun.spawn(
    process.env.RCHAT_CLI_FIXTURE_BIN
      ? [process.env.RCHAT_CLI_FIXTURE_BIN, '--ignored']
      : [
          'cargo',
          'test',
          '--locked',
          '-p',
          'rchat-cli-core',
          '--test',
          'cli_approval',
          '--',
          '--ignored',
        ],
    {
      env: {
        ...process.env,
        RCHAT_DEVICE_SITE: site.base,
        RCHAT_DEVICE_TEST: dir,
        RCHAT_DEVICE_APP: client,
        RCHAT_DEVICE_PASSWORD: site.password,
        RCHAT_DEVICE_TEST_PHRASE: localPhrase,
      },
      stdout: 'inherit',
      stderr: 'inherit',
    }
  )
  assert.equal(await child.exited, 0, 'Could not prepare the encrypted DMs')
  return JSON.parse(await readFile(join(dir, 'public.json'), 'utf8')) as {
    keys: EncryptionApplicationKeys
    chats: Record<'bob' | 'carol', { dm: number; group: string }>
  }
}

async function run(site: Site, dir: string) {
  const { register, api, base, password } = site
  const owner = await register('owner')
  const alice = await register('alice')
  await register('bob')
  await register('carol')
  await command(
    site,
    dir,
    ['account', 'login', 'alice'],
    [['Password  ', password]],
    'This device is ready.'
  )
  const callback = 'https://reader.example/return'
  const ordinary = ['openid', 'profile', 'dms.read', 'dms.send', 'realtime']
  const scopes = [...ordinary, 'encrypted.read', 'encrypted.send']
  const { client_id, client_secret } = await api<RegisteredApplication>(
    '/applications',
    'POST',
    owner,
    {
      kind: 'oauth',
      name: 'Reading list',
      redirect_uris: [callback],
      require_par: true,
      scopes,
    }
  )
  assert(client_secret)
  const { keys, chats } = await fixture(site, dir, client_id)
  const { bob, carol } = chats
  assert.notEqual(bob.group, carol.group)
  const dm = 'dm:' + bob.dm
  const sent = await command(
    site,
    dir,
    ['send', dm, 'CLI encrypted message'],
    [],
    '"encrypted":true'
  )
  assert(!sent.includes('CLI encrypted message'))
  await command(site, dir, ['read', dm, '--limit', '5'], [], 'CLI encrypted message')
  const filename = 'private-attachment.txt'
  const bytes = Buffer.from('RChat encrypted attachment\n'.repeat(10000))
  await writeFile(join(dir, filename), bytes, { mode: 0o600 })
  const receipt = await command(site, dir, ['send', dm, '--file', filename], [], '"encrypted":true')
  assert(!receipt.includes(filename))
  const messages = await api<
    { id: number; content: string; e2ee?: { media?: { filename: string } | null } | null }[]
  >('/dms/' + bob.dm + '/messages', 'GET', alice)
  assert(messages.some(message => message.e2ee))
  assert(messages.every(message => !message.content.includes('CLI encrypted message')))
  const attached = messages.find(message => message.e2ee?.media)
  assert(attached, 'Expected an encrypted file message')
  assert.equal(attached.e2ee?.media?.filename, 'file')
  assert(!JSON.stringify(attached).includes(filename))
  const destination = await mkdtemp(join(dir, 'received-'))
  await command(
    site,
    dir,
    ['download', 'message', String(attached.id), '--out', destination],
    [],
    '"message_id"'
  )
  const saved = await readdir(destination)
  assert.deepEqual(saved, [filename])
  assert(bytes.equals(await readFile(join(destination, filename))), 'Attachment bytes changed')
  console.log('The CLI recovered the original filename and contents from the encrypted DM.')
  async function post<T>(path: string, body: Record<string, string>): Promise<T> {
    const response = await fetch(base + '/oauth/' + path, {
      method: 'POST',
      redirect: 'error',
      headers: {
        Authorization: 'Basic ' + Buffer.from(client_id + ':' + client_secret).toString('base64'),
      },
      body: new URLSearchParams(body),
    })
    assert(response.ok, path + ' returned ' + response.status)
    return response.json() as Promise<T>
  }
  const { verifier, challenge } = pkcePair()
  const state = crypto.randomUUID()
  const { request_uri } = await post<{ request_uri: string }>('par', {
    client_id,
    response_type: 'code',
    redirect_uri: callback,
    scope: scopes.join(' '),
    code_challenge_method: 'S256',
    code_challenge: challenge,
    state,
    nonce: crypto.randomUUID(),
    prompt: 'consent',
    e2ee_device: JSON.stringify(keys),
  })
  const page = await redirect(
    base + '/oauth/authorize?' + new URLSearchParams({ client_id, request_uri })
  )
  const returned = await decision(site, alice, page)
  assert.equal(returned.searchParams.get('state'), state)
  const code = returned.searchParams.get('code')
  assert(code)
  const grant = async () => {
    const all = await api<ConnectedApplication[]>('/me/grants', 'GET', alice)
    assert.equal(all.length, 1)
    assert.equal(all[0].application.id, client_id)
    return all[0]
  }
  const device = async () => {
    const { devices } = await api<Directory>('/e2ee/users/alice/devices', 'GET', alice)
    const found = devices.find(d => d.id === keys.device_id)
    assert(found)
    return found
  }
  async function check(token: string, approved: boolean) {
    const info = await post<{ active: boolean; scope: string }>('introspect', { token })
    assert(info.active)
    assert.deepEqual(new Set(info.scope.split(' ')), new Set(approved ? scopes : ordinary))
    const state = await api<DeviceState>(
      '/e2ee/application_state',
      'GET',
      token,
      undefined,
      approved ? 200 : 403
    )
    if (approved) assert.equal(state.id, keys.device_id)
  }
  async function checkChat(token: string, chat: typeof bob, allowed: boolean) {
    const response = await api<DmGroup>(
      '/dms/' + chat.dm + '/e2ee_group',
      'POST',
      token,
      { compliance_seen: false },
      allowed ? 200 : 404
    )
    if (allowed) assert.equal(response.group.id, chat.group)
  }
  const refresh = (tokens: TokenResponse) => {
    assert(tokens.refresh_token)
    return post<TokenResponse>('token', {
      grant_type: 'refresh_token',
      refresh_token: tokens.refresh_token,
    })
  }
  const select = (numbers: string, word: string, success: string) =>
    command(
      site,
      dir,
      ['apps', 'encrypted-access', client_id],
      [
        ['Enter chat numbers', numbers],
        ['Type ' + word + ' to confirm', word],
      ],
      'Encrypted access ' + success + '.'
    )
  const pending = await grant()
  assert(pending.encrypted_review_until && !pending.e2ee_device_id)
  assert.deepEqual(new Set(pending.scopes), new Set(ordinary))
  const issued = await post<TokenResponse>('token', {
    grant_type: 'authorization_code',
    code,
    code_verifier: verifier,
    redirect_uri: callback,
  })
  await check(issued.access_token, false)
  const review = await select('1,2', 'allow', 'approved')
  assert(review.includes('1. DM with bob') && review.includes('2. DM with carol'))
  const approved = await grant()
  assert.equal(approved.e2ee_device_id, keys.device_id)
  assert.deepEqual(new Set(approved.scopes), new Set(scopes))
  const first = (await device()).chat_list?.list
  assert.equal(first?.seq, 1)
  assert.deepEqual(first.groups.map(g => g.group_id).sort(), [bob.group, carol.group].sort())
  await check(issued.access_token, false)
  const refreshed = await refresh(issued)
  await check(refreshed.access_token, true)
  await checkChat(refreshed.access_token, bob, true)
  await checkChat(refreshed.access_token, carol, true)
  console.log('CLI approved two DMs. Only the refreshed token gained encrypted permissions.')
  const edit = await select('2', 'save', 'updated')
  assert.equal(edit.match(/\[current\]/g)?.length, 2)
  const partial = (await device()).chat_list?.list
  assert.equal(partial?.seq, 2)
  assert.deepEqual(
    partial.groups.map(g => g.group_id),
    [carol.group]
  )
  await check(refreshed.access_token, true)
  await checkChat(refreshed.access_token, bob, false)
  await checkChat(refreshed.access_token, carol, true)
  console.log('The signed list kept only Carol and the application device stayed active.')
  const remove = await select('none', 'remove', 'removed')
  assert.match(remove, /DM with carol .*\[current\]/)
  assert.doesNotMatch(remove, /DM with bob .*\[current\]/)
  assert.equal((await device()).state, 'revoked')
  const final = await grant()
  assert(!final.e2ee_device_id)
  assert.deepEqual(new Set(final.scopes), new Set(ordinary))
  await check(refreshed.access_token, false)
  await check((await refresh(refreshed)).access_token, false)
  await command(site, dir, ['account', 'logout'], [['Type logout', 'logout']], 'Signed out.')
  console.log('Removal revoked the device and preserved ordinary permissions through refresh.')
}

if (import.meta.main) {
  const port = await freePort()
  const dir = await mkdtemp(join(tmpdir(), 'rchat-encrypted-cli-'))
  try {
    await withSite(site => run(site, dir), {
      port,
      env: {
        APP_MODE: 'api-only',
        PUBLIC_URL: 'http://127.0.0.1:' + port,
        E2EE: 'on',
        FEATURE_OAUTH_PROVIDER: 'on',
        APP_ENCRYPTED_ACCESS: 'on',
        ENCRYPTION_KEYS: 'site:' + randomToken(),
        RATE_LIMIT_BURST: '600',
      },
    })
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
