// Run with Bun on Unix after building server, rchat-cli and the web crypto module.
// RCHAT_SERVER and RCHAT_CLI_BIN can select existing builds.
import assert from 'node:assert/strict'
import { createHash, generateKeyPairSync, sign } from 'node:crypto'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import binaryen from 'binaryen'
import { writePluginPackage } from '@rchat/plugin/package_writer'
import { ensureCrypto } from '../apps/web/app/lib/__tests__/helpers/crypto'
import { inspection } from '../apps/web/app/lib/__tests__/helpers/plugin_package'
import { canonicalData } from '../apps/web/app/lib/packages/value'
import { rustWorker } from '../apps/web/app/lib/plugins/build/rust_worker'
import { createPluginLifecycle } from '../apps/web/app/lib/plugins/lifecycle'
import {
  installedPlugin,
  pluginArchive,
  pluginStore,
  setPluginEnabled,
} from '../apps/web/app/lib/plugins/registry'
import { withSite, type Site } from './identity/instance'

const key = generateKeyPairSync('ed25519')
const signer = key.publicKey.export({ format: 'jwk' }).x!
const hash = (bytes: Uint8Array) => createHash('sha256').update(bytes).digest()
const plugin = 'orchard'
const dep = 'orchard-base'
const peer = 'orchard-peer'
const encoder = new TextEncoder()

// The same rchat-1 module and signed archive run in both clients. Change
// the first ASCII byte of a non-empty input to the selected initial.
function moduleBytes(initial: number) {
  const module = binaryen.parseText(`(module
    (memory (export "memory") 1 2)
    (func (export "rchat_plugin_abi") (result i32) (i32.const 1))
    (func (export "rchat_alloc") (param i32) (result i32) (i32.const 128))
    (func (export "rchat_on_message") (param i32 i32) (result i64)
      (i32.store8 (local.get 0) (i32.const ${initial}))
      (i64.or (i64.shl (i64.extend_i32_u (local.get 0)) (i64.const 32)) (i64.extend_i32_u (local.get 1))))
  )`)
  try {
    return module.emitBinary()
  } finally {
    module.dispose()
  }
}

function pack(id: string, version: string, wasm?: number, dependency = false, changed = false) {
  const worker = encoder.encode(
    wasm ? rustWorker : 'export default {onMessage(text) {return "JS " + text.toUpperCase()}}'
  )
  const files = [{ name: 'worker.js', body: worker }]
  if (wasm) files.push({ name: 'plugin.wasm', body: moduleBytes(wasm) })
  const manifest = canonicalData({
    id,
    version,
    name: 'Orchard',
    api: 1,
    min_app: '0.6.0',
    license: 'MIT',
    ...(wasm && { abi: 'rchat-1' }),
    parts: { worker: 'worker.js', ...(wasm && { wasm: 'plugin.wasm' }) },
    settings: [{ key: 'initial' }],
    permissions: {
      required: changed ? ['read:messages', 'read:settings'] : ['read:messages'],
      optional: changed ? ['read:profile'] : ['read:profile', 'read:encrypted'],
    },
    depends: dependency ? { [dep]: '^1.0.0' } : {},
    files: Object.fromEntries(files.map(f => [f.name, hash(f.body).toString('hex')])),
  })
  const message = Buffer.concat([Buffer.from('rchat-plugin-sig-v1\n'), hash(manifest)])
  const signature = canonicalData({
    alg: 'ed25519',
    key: signer,
    sig: sign(null, message, key.privateKey).toString('base64url'),
  })
  return writePluginPackage([
    { name: 'manifest.json', body: manifest },
    ...files,
    { name: 'SIGNATURE', body: signature },
  ])
}

const releases = {
  base: pack(dep, '1.0.0', 65),
  minor: pack(dep, '1.1.0', 66),
  major: pack(dep, '2.0.0', 67),
  js: pack(plugin, '1.0.0', undefined, true),
  peer: pack(peer, '1.0.0', 80, true),
  wasm: pack(plugin, '2.0.0', 87, false, true),
}
type Release = keyof typeof releases
const file = (release: Release) => release + '.rchat-plugin'

async function web() {
  await ensureCrypto()
  const data = new Map<string, string>()
  const device = {
    read: (key: string) => data.get(key) ?? null,
    write(key: string, value: string | null) {
      if (value === null) data.delete(key)
      else data.set(key, value)
      return true
    },
  }
  const files = new Map<string, Blob>()
  const archives = {
    async put(key: string, value: Blob) {
      files.set(key, value)
    },
    async get(key: string) {
      return files.get(key) ?? null
    },
    async remove(key: string) {
      files.delete(key)
    },
  }
  const options = {
    device,
    archives,
    inspection: { ...inspection, source: null, pin: signer },
    now: () => 1,
  }
  const store = pluginStore(options)
  const lifecycle = createPluginLifecycle(options)
  const restored = createPluginLifecycle(options)
  const other = { ...options, key: 'other-device' }
  const sibling = await createPluginLifecycle(other).install(releases.base)
  try {
    const first = await lifecycle.install(releases.base)
    assert.equal(first.plugin.signer?.key, signer)
    assert.deepEqual(first.record.grants, ['read:messages'])
    const active = await lifecycle.start(releases.base)
    assert(active)
    assert.equal(await active.runtime.call('rust.message', 'apple'), 'Apple')
    assert(lifecycle.disable(dep))
    await assert.rejects(active.runtime.call('rust.message', 'apple'))
    assert.equal(await lifecycle.start(releases.base), null)
    const next = await lifecycle.install(releases.minor)
    assert.equal(next.record.enabled, false)
    assert.equal(await pluginArchive(first.record, options), null)
    assert.deepEqual(await pluginArchive(next.record, options), releases.minor)
    assert.equal(installedPlugin(dep, other)?.version, '1.0.0')
    assert(setPluginEnabled(dep, true, options))
    assert.equal(await restored.start(releases.base), null)
    const updated = await restored.start(releases.minor)
    assert(updated)
    assert.equal(await updated.runtime.call('rust.message', 'berry'), 'Berry')
    const pending = updated.runtime.call('rust.message', 'late')
    assert(restored.disable(dep))
    await assert.rejects(pending)
    assert(store.setGrants(dep, []))
    assert(store.setEnabled(dep, true))
    assert.equal(await restored.start(releases.minor), null)
    assert(store.setGrants(dep, ['read:messages', 'read:profile']))
    const reapproved = await restored.start(releases.minor)
    assert(reapproved)
    assert.equal(await reapproved.runtime.call('rust.message', 'banana'), 'Banana')
    const expansion = pack(dep, '1.2.0', 67, false, true)
    const expanded = await restored.install(expansion)
    assert.deepEqual(expanded.record.grants, ['read:messages', 'read:profile'])
    await assert.rejects(reapproved.runtime.call('rust.message', 'late'))
    assert.equal(await restored.start(expansion), null)
    assert(store.setGrants(dep, [...expanded.record.grants, 'read:settings']))
    const replacement = await restored.start(expansion)
    assert(replacement)
    assert.equal(await replacement.runtime.call('rust.message', 'cake'), 'Cake')
    assert(restored.revoke(dep))
    await assert.rejects(replacement.runtime.call('rust.message', 'late'))
    assert.equal(installedPlugin(dep, options), null)
    assert.equal(await restored.start(expansion), null)
    assert(installedPlugin(dep, other)?.enabled)
    assert.deepEqual(await pluginArchive(sibling.record, other), releases.base)
    assert.equal(files.size, 1)
    assert(pluginStore(other).remove(dep))
    assert.equal(files.size, 0)
    console.log(
      'Web worker passed signed Wasm dispatch, disabled upgrade, grant withdrawal, pending-call cancellation and removal'
    )
  } finally {
    lifecycle.stop(dep)
    restored.stop(dep)
  }
}

type Answer = [string, string]
async function native(site: Site, dir: string) {
  const binary = resolve(process.env.RCHAT_CLI_BIN ?? 'target/debug/rchat-cli')
  const pass = crypto.randomUUID()
  const vault = join(dir, 'vault')
  const account = (name: string) => name + '@' + new URL(site.base).host
  let commands = 0
  let expectedRefusals = 0
  async function command(args: string[], answers: Answer[] = [], expected = 0) {
    const prompts: Answer[] = [['Local passphrase  ', pass], ...answers]
    const decoder = new TextDecoder()
    let output = ''
    const terminal = new Bun.Terminal({
      data(_, bytes) {
        output += decoder.decode(bytes, { stream: true })
      },
    })
    try {
      const child = Bun.spawn([binary, '--data-dir', vault, ...args], {
        cwd: dir,
        terminal,
        env: { HOME: dir, RCHAT_CLI_KEYSTORE: 'passphrase', TOKIO_WORKER_THREADS: '2' },
      })
      const timer = setTimeout(() => child.kill(), 45_000)
      try {
        let offset = 0
        for (const [prompt, answer] of prompts) {
          while (
            !output.includes(prompt, offset) &&
            child.exitCode === null &&
            child.signalCode === null
          )
            await Bun.sleep(10)
          assert(
            output.includes(prompt, offset),
            'Missing prompt ' + prompt + ' for ' + args.slice(2, 5).join(' ')
          )
          if (answer === pass || answer === site.password) {
            while (terminal.localFlags & 8 && child.exitCode === null && child.signalCode === null)
              await Bun.sleep(10)
            assert.equal(terminal.localFlags & 8, 0)
          }
          offset = output.length
          terminal.write(answer + '\n')
        }
        assert.equal(
          await child.exited,
          expected,
          'Unexpected exit for ' + args.slice(2, 5).join(' ')
        )
        assert(!output.includes(pass) && !output.includes(site.password), 'Secret echoed')
        commands++
        if (expected) expectedRefusals++
        return output.replaceAll('\r', '')
      } finally {
        clearTimeout(timer)
        if (child.exitCode === null) child.kill()
        await child.exited
      }
    } finally {
      terminal.close()
    }
  }

  for (const user of ['alice', 'bob']) {
    await site.register(user)
    const prompts: Answer[] = []
    if (user === 'alice') prompts.push(['Repeat local passphrase  ', pass])
    prompts.push(['Password  ', site.password])
    await command(['--instance', site.base, 'account', 'login', user, '--no-device'], prompts)
  }
  for (const release of Object.keys(releases) as Release[])
    await writeFile(join(dir, file(release)), releases[release])
  const cli = (args: string[], answers: Answer[] = [], status = 0, user = 'alice') =>
    command(['--account', account(user), 'plugin', ...args], answers, status)
  const confirm = (action: string): Answer => ['Type ' + action + ' to confirm', action]
  const save = (id: string, release: Release, verb = 'install', status = 0) =>
    cli([verb, file(release), '--signer', signer], status ? [] : [confirm(verb + ' ' + id)], status)
  const enable = (id: string) => cli(['enable', id], [confirm('enable ' + id)])
  const remove = (id: string) => cli(['remove', id], [confirm('remove ' + id)])
  const run = (id: string, line: string) =>
    cli(['run', id], [['Enter text or press Enter to cancel.', line]])
  const grant = (id: string, p: string) =>
    cli(['grant', id, p], [...(p === 'read:encrypted' ? [confirm(p)] : []), confirm('grant ' + id)])
  await save(plugin, 'js', 'install', 7)
  await save(dep, 'base')
  await save(plugin, 'js')
  await save(peer, 'peer')
  await cli(['enable', plugin], [], 11)
  await enable(dep)
  await enable(plugin)
  await enable(peer)
  assert((await run(plugin, 'apple')).includes('Plugin Orchard: JS APPLE'))
  assert((await run(peer, 'pear')).includes('Plugin Orchard: Pear'))
  await cli(['run', plugin], [], 3, 'bob')
  assert(!(await cli(['list'], [], 0, 'bob')).includes(plugin))
  await cli(['install', file('base'), '--signer', signer], [confirm('install ' + dep)], 0, 'bob')
  await cli(['enable', dep], [confirm('enable ' + dep)], 0, 'bob')
  console.log('CLI passed signed JS and Wasm execution, prerequisite checks and sibling isolation')
  await cli(['remove', dep], [], 7)
  await save(dep, 'major', 'update', 7)
  await save(dep, 'minor', 'update')
  assert.equal((await cli(['list'])).match(/blocked by dependency changes/g)?.length, 2)
  await enable(dep)
  await cli(['run', plugin], [], 11)
  await cli(['run', peer], [], 11)
  await enable(plugin)
  await enable(peer)
  assert((await run(dep, 'berry')).includes('Plugin Orchard: Berry'))
  assert((await run(plugin, 'apricot')).includes('Plugin Orchard: JS APRICOT'))
  console.log('CLI required both dependents to renew approval after a shared dependency upgrade')
  await grant(plugin, 'read:profile')
  await grant(plugin, 'read:encrypted')
  await cli(['revoke', plugin, 'read:messages'], [confirm('revoke ' + plugin)])
  const after = await cli(['grants', plugin])
  assert(after.includes('read:messages  denied') && after.includes('read:encrypted  denied'))
  assert(after.includes('read:profile  granted'))
  await cli(['run', plugin], [], 5)
  await grant(plugin, 'read:messages')
  await enable(plugin)
  await cli(['update', file('wasm')], [['Type update ' + plugin, '']], 10)
  assert((await run(plugin, 'lime')).includes('Plugin Orchard: JS LIME'))
  await save(plugin, 'wasm', 'update')
  await cli(['run', plugin], [], 11)
  const grants = await cli(['grants', plugin])
  assert(
    grants.includes('read:profile  granted') &&
      grants.includes('read:settings  granted') &&
      !grants.includes('read:encrypted')
  )
  await enable(plugin)
  assert((await run(plugin, 'water')).includes('Plugin Orchard: Water'))
  await save(plugin, 'js', 'update', 7)
  await cli(['disable', plugin])
  await cli(['run', plugin], [], 11)
  await remove(plugin)
  await cli(['grants', plugin], [], 3)
  await remove(peer)
  await remove(dep)
  assert(!(await cli(['list'])).includes('orchard'))
  const independent = await cli(
    ['run', dep],
    [['Enter text or press Enter to cancel.', 'apple']],
    0,
    'bob'
  )
  assert(independent.includes('Plugin Orchard: Apple'))
  await cli(['remove', dep], [confirm('remove ' + dep)], 0, 'bob')
  assert(!(await cli(['list'], [], 0, 'bob')).includes('orchard'))
  console.log(
    `CLI passed grants, cascading revoke, cancelled and accepted upgrades, downgrade refusal and removal (${commands} commands, ${expectedRefusals} expected nonzero exits)`
  )
}

await web()
const dir = await mkdtemp(join(tmpdir(), 'rchat-plugin-'))
try {
  await withSite(site => native(site, dir), {
    env: {
      APP_MODE: 'api-only',
      FEATURE_FED: 'off',
      FEATURE_ACTIVITYPUB: 'off',
      TOKIO_WORKER_THREADS: '2',
    },
  })
} finally {
  await rm(dir, { recursive: true, force: true })
}
