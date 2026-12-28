import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { delimiter, join } from 'node:path'
import { BUILDS } from './build_stamp'
import { prepareStandalone } from './prepare_next_standalone'
import { packagesFor, verifyPackage } from './verify_updates.mjs'
import {
  TEMPLATES,
  altstoreSource,
  appVersion,
  fill,
  iosApp,
  ipaPermissions,
  packagingValues,
  releaseMeta,
  tauriConfig,
  templatesFor,
  updateTargets,
  updaterManifest,
} from './release'

const base = { base: '0.2.2', date: '2026-11-02', runNumber: 70001 }

describe('release meta', () => {
  test('a version tag is a stable release', () => {
    expect(releaseMeta({ ...base, refType: 'tag', refName: '0.3.0' })).toEqual({
      channel: 'stable',
      version: '0.3.0',
      tag: '0.3.0',
      title: 'RChat 0.3.0',
      prerelease: false,
      wixVersion: '',
      dockerTags: ['latest', '0.3.0'],
      linuxBundles: 'deb,rpm',
      versionCode: 70001,
    })
  })

  test('a pre-release tag is not latest and has no rpm', () => {
    const meta = releaseMeta({ ...base, refType: 'tag', refName: '0.3.0-rc.1' })
    expect(meta.version).toBe('0.3.0-rc.1')
    expect(meta.tag).toBe('0.3.0-rc.1')
    expect(meta.prerelease).toBe(true)
    expect(meta.wixVersion).toBe('0.3.0.4466')
    expect(meta.dockerTags).toEqual(['0.3.0-rc.1'])
    expect(meta.linuxBundles).toBe('deb')
  })

  test('other tags are refused, v tags too', () => {
    expect(() => releaseMeta({ ...base, refType: 'tag', refName: 'weekly' })).toThrow()
    expect(() => releaseMeta({ ...base, refType: 'tag', refName: 'v0.3.0' })).toThrow()
  })

  test('the schedule makes a weekly build of the next patch', () => {
    expect(releaseMeta({ ...base, refType: 'branch', refName: 'main' })).toEqual({
      channel: 'weekly',
      version: '0.2.3-weekly.20261102',
      tag: 'weekly-2026-11-02',
      title: 'Weekly 2026-11-02',
      prerelease: true,
      wixVersion: '0.2.3.4466',
      dockerTags: ['weekly', 'nightly', 'weekly-2026-11-02'],
      linuxBundles: 'deb',
      versionCode: 70001,
    })
  })

  test('the app version is the one Tauri reads, and the root package.json agrees', () => {
    const rootVersion = JSON.parse(
      readFileSync(join(import.meta.dir, '..', 'package.json'), 'utf8')
    ).version
    const tauri = JSON.parse(
      readFileSync(join(import.meta.dir, '..', 'apps/desktop/src-tauri/tauri.conf.json'), 'utf8')
    )
    expect(tauri.version).toBe('../../web/package.json')
    expect(appVersion()).toBe(rootVersion)
  })
})

// The profanity filter's wasm is git-ignored, so every app build makes it before the web build.
describe('app builds', () => {
  const read = (path: string) => readFileSync(join(import.meta.dir, '..', path), 'utf8')

  test('deployment defaults use the same image tag as the release', () => {
    const chart = Bun.YAML.parse(read('deploy/helm/rchat/Chart.yaml')) as { appVersion: string }
    const { images } = Bun.YAML.parse(read('deploy/k8s/kustomization.yaml')) as {
      images: { name: string; newTag: string }[]
    }
    const name = 'ghcr.io/robbyv2/rchat'
    const version = appVersion()
    expect(chart.appVersion).toBe(version)
    expect(images).toContainEqual({ name, newTag: version })
    for (const module of ['vm', 'hetzner']) {
      const variables = read(`deploy/terraform/modules/${module}/main.tf`)
      expect(variables).toContain(`default = "${name}:${version}"`)
    }
  })

  test('the hosted web build packages static assets into Next standalone output', () => {
    const web = JSON.parse(read('apps/web/package.json')) as {
      scripts?: Record<string, string>
    }
    expect(web.scripts?.build).toContain('bun ../../scripts/prepare_next_standalone.ts')
    expect(web.scripts?.['build:desktop']).toBe(
      'STATIC_EXPORT=true NEXT_PUBLIC_CLIENT_ONLY=true bun run build'
    )
    expect(web.scripts?.build).toContain('bun scripts/sw_manifest.ts')
    expect(prepareStandalone('/missing', true)).toBeUndefined()
    const recipe = read('jfiles/src/build.just')
    expect(recipe).toContain("-- 'bun run build'")
    expect(recipe).not.toContain('cp -r .next/static')
    expect(recipe).not.toContain('cp -r public')
  })

  test('standalone assets survive replacement and removal of the linked build tree', () => {
    const root = mkdtempSync(join(tmpdir(), 'rchat-portable-next-'))
    try {
      const web = join(root, 'web')
      const client = join(web, '.next', 'standalone', 'apps', 'web')
      const assets = join(root, 'assets')
      for (const path of [
        join(web, '.next', 'static'),
        join(web, 'public'),
        join(client, 'public'),
        join(assets, 'wasm'),
      ])
        mkdirSync(path, { recursive: true })
      writeFileSync(join(web, '.next', 'static', 'app.js'), 'app')
      writeFileSync(join(assets, 'wasm', 'core.wasm'), 'one')
      for (const path of [web, client])
        symlinkSync(join(assets, 'wasm'), join(path, 'public', 'wasm'), 'junction')
      if (process.platform !== 'win32') {
        writeFileSync(join(assets, 'sw-manifest.js'), 'shell')
        symlinkSync(join(assets, 'sw-manifest.js'), join(web, 'public', 'sw-manifest.js'))
      }
      expect(prepareStandalone(web, false)).toBe(client)
      writeFileSync(join(assets, 'wasm', 'core.wasm'), 'two')
      const wasm = join(client, 'public', 'wasm', 'core.wasm')
      expect(readFileSync(wasm, 'utf8')).toBe('one')
      prepareStandalone(web, false)
      rmSync(assets, { recursive: true })
      expect(readFileSync(wasm, 'utf8')).toBe('two')
      expect(readFileSync(join(client, '.next', 'static', 'app.js'), 'utf8')).toBe('app')
      if (process.platform !== 'win32')
        expect(readFileSync(join(client, 'public', 'sw-manifest.js'), 'utf8')).toBe('shell')
    } finally {
      rmSync(root, { recursive: true, force: true })
    }
  })

  test('the image builds the public assets without local output or links', () => {
    const ignored = read('.dockerignore').split(/\r?\n/)
    for (const file of ['wasm', 'noise', 'sw-manifest.js', 'sw-manifest.json'])
      expect(ignored).toContain('apps/web/public/' + file)
  })

  test('publishes the versioned static export with its checksum on both release channels', () => {
    const desktop = read('.github/workflows/desktop.yml')
    const release = read('.github/workflows/release.yml')
    expect(desktop).toContain('cp apps/web/out/index.html apps/web/out/404.html')
    expect(desktop).toContain('bun scripts/release.ts client apps/web/out client-dist')
    expect(release).toContain('client-archive: true')
    expect(release).toContain("pattern: '{client,desktop,mobile,server}-*'")
    const sums = release.match(/^ +sha256sum -- \* > SHA256SUMS$/m)?.[0].trim()
    expect(sums).toBeDefined()

    const dir = mkdtempSync(join(tmpdir(), 'rchat-release-client-'))
    try {
      const out = join(dir, 'out')
      const build = join(dir, 'build', 'out')
      mkdirSync(build, { recursive: true })
      symlinkSync(build, out, 'junction')
      writeFileSync(join(out, 'index.html'), 'Welcome')
      writeFileSync(join(out, '.nojekyll'), '')
      writeFileSync(join(dir, 'outside.txt'), 'exclude')
      for (const [version, source] of [
        ['0.3.0', out],
        ['0.3.1-weekly.20261123', build],
      ]) {
        const dist = join(dir, version)
        const name = `rchat-client_${version}.tar.gz`
        const run = spawnSync(
          process.execPath,
          [join(import.meta.dir, 'release.ts'), 'client', source, dist],
          {
            env: { ...process.env, VERSION: version },
          }
        )
        expect(run.status).toBe(0)
        const entries = spawnSync('tar', ['-tzf', join(dist, name)], { encoding: 'utf8' })
        expect(entries.stdout.trim().split('\n').sort()).toEqual([
          'out/',
          'out/.nojekyll',
          'out/index.html',
        ])
        expect(spawnSync('sh', ['-c', sums!], { cwd: dist }).status).toBe(0)
        const hash = createHash('sha256')
          .update(readFileSync(join(dist, name)))
          .digest('hex')
        expect(readFileSync(join(dist, 'SHA256SUMS'), 'utf8')).toBe(`${hash}  ${name}\n`)
      }
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  test('the Tauri build command builds the wasm before the static export, then bundles the docs', () => {
    const scripts = JSON.parse(read('package.json')).scripts as Record<string, string>
    const tauri = JSON.parse(read('apps/desktop/src-tauri/tauri.conf.json'))
    const run = (tauri.build.beforeBuildCommand.script as string).match(/^bun run ([\w:]+)$/)?.[1]
    // The steps run through build_stamp.ts, which skips them when nothing they use changed.
    expect(scripts[run ?? '']).toBe('bun scripts/build_stamp.ts tauri')
    expect(BUILDS.tauri.command.split(' && ')).toEqual([
      'bun scripts/build_stamp.ts wasm',
      'bun run build:desktop',
      'bun scripts/bundle_docs.ts',
    ])
    expect(BUILDS.wasm.command).toBe('bun run build:wasm')
    for (const crate of [
      'wasm',
      'picture-wasm',
      'automation-wasm',
      'crypto-wasm',
      'e2ee-wasm',
      'media-strip-wasm',
      'network-wasm',
      'p2p-wasm',
    ]) {
      const profile = crate === 'p2p-wasm' ? '--profile p2p-fat --no-opt' : '--release'
      expect(scripts['build:wasm']).toContain(
        `wasm-pack build crates/${crate} --mode no-install --target web --out-dir ../../apps/web/public/wasm ${profile}`
      )
    }
  })

  test('every desktop and mobile job has wasm-pack and the wasm target', () => {
    for (const file of ['desktop.yml', 'mobile.yml']) {
      const jobs = read(`.github/workflows/${file}`)
        .split(/\n {2}(?=[\w-]+:\n)/)
        .slice(1)
      expect(jobs.length).toBeGreaterThan(0)
      for (const job of jobs.filter(j => /bun run tauri (?!bundle )/.test(j))) {
        expect(job).toContain('bash scripts/install-wasm-tools.sh')
        expect(job).toContain('wasm32-unknown-unknown')
      }
    }
  })

  test('Xcode builds for the selected SDK and respects a requested device', () => {
    const bin = mkdtempSync(join(tmpdir(), 'rchat-xcode-'))
    const launcher = join(import.meta.dir, '../apps/desktop/scripts/ios/xcodebuild')
    try {
      writeFileSync(join(bin, 'xcrun'), '#!/bin/sh\nprintf "%s\\n" "$@"\n', { mode: 0o755 })
      const run = (args: string[], added: string[] = []) => {
        const result = spawnSync('sh', [launcher, ...args], {
          env: { ...process.env, PATH: [bin, process.env.PATH].join(delimiter) },
          encoding: 'utf8',
        })
        expect(result.status).toBe(0)
        expect(result.stdout.trimEnd().split('\n')).toEqual(['xcodebuild', ...args, ...added])
      }
      run(
        ['-sdk', 'iphoneos', '-scheme', 'Chat App', 'archive'],
        ['-destination', 'generic/platform=iOS']
      )
      run(['build', '-sdk', 'iphonesimulator'], ['-destination', 'generic/platform=iOS Simulator'])
      run(['-sdk', 'iphoneos', 'build', '-destination', 'id=123'])
      run(['-sdk', 'macosx', 'build'])
      run(['-sdk', 'iphoneos', '-showBuildSettings'])
      run(['-exportArchive'])
    } finally {
      rmSync(bin, { force: true, recursive: true })
    }
  })

  test('the iOS job always makes the sideload IPA, and the signed one only with the secrets', () => {
    const job = read('.github/workflows/mobile.yml').split('\n  mobile-ios:\n')[1]
    const step = (name: string) => job.split(`- name: ${name}\n`)[1].split(/\n {6}(?:- |# )/)[0]
    const sideload = step('Build sideload IPA')
    expect(sideload).not.toContain('if:')
    expect(sideload).toContain('PLATFORM=ios bun ../../../scripts/release.ts tauri-config')
    expect(sideload).toContain('bun run tauri ios build --ci --no-sign --target aarch64')
    expect(sideload).toContain('--build-number "$BUILD_NUMBER"')
    expect(sideload).toContain('../scripts/sideload-ipa.sh "$ipa" "$GITHUB_WORKSPACE/dist/$NAME"')
    expect(sideload).toContain(
      "format('RChat_{0}_ios_sideload.ipa', inputs.version) || 'RChat_sideload.ipa'"
    )
    expect(step('Check the sideload IPA')).toContain('codesign --verify')
    const signed = step('Build signed IPA')
    expect(signed).toContain("if: steps.signing.outputs.present == 'true'")
    expect(signed).not.toContain('--no-sign')
    expect(signed).toContain('dist/RChat_${VERSION}_ios.ipa')
    expect(job).not.toContain('steps.run.outputs.build')
    expect(job).not.toMatch(/-----BEGIN|\.p12|\.mobileprovision/)
  })
})

describe('tauri config', () => {
  test('no secrets: no updater files, no signing', () => {
    expect(tauriConfig({})).toEqual({ bundle: { createUpdaterArtifacts: false, windows: {} } })
  })

  test('a key without the public key does not sign', () => {
    expect(tauriConfig({ hasKey: true }).bundle.createUpdaterArtifacts).toBe(false)
  })

  test('a stable release without the updater key is refused, a weekly one is not', () => {
    expect(() => tauriConfig({ channel: 'stable', hasKey: true })).toThrow('stable release')
    expect(() => tauriConfig({ channel: 'stable', pubkey: 'PUB' })).toThrow('stable release')
    expect(tauriConfig({ channel: 'stable', pubkey: 'PUB', hasKey: true }).bundle).toMatchObject({
      createUpdaterArtifacts: true,
    })
    expect(tauriConfig({ channel: 'weekly' }).bundle.createUpdaterArtifacts).toBe(false)
    expect(() => tauriConfig({ channel: 'weekly', pubkey: 'PUB' })).toThrow('both updater keys')
    expect(() => tauriConfig({ channel: 'weekly', hasKey: true })).toThrow('both updater keys')
  })

  test('the desktop builds pass their channel, and a stable re-run keeps the release', () => {
    const read = (path: string) => readFileSync(join(import.meta.dir, '..', path), 'utf8')
    const desktop = read('.github/workflows/desktop.yml')
    expect(desktop).toContain('CHANNEL: ${{ inputs.channel }}')
    const stable = read('.github/workflows/release.yml').split('- name: Stable release')[1]
    const step = stable.split('- name:')[0]
    const assets = step.indexOf('gh release upload "$TAG" "${assets[@]}" --clobber')
    expect(assets).toBeGreaterThan(0)
    expect(step.indexOf('gh release upload "$TAG" dist/latest.json --clobber')).toBeGreaterThan(
      assets
    )
    expect(step).toContain('if [ "$file" != dist/latest.json ]')
    expect(step).not.toContain('gh release delete')
  })

  test('iOS gets the numeric version, which CFBundleShortVersionString needs', () => {
    expect(tauriConfig({ version: '0.4.1-weekly.20261116', platform: 'ios' }).version).toBe('0.4.1')
    expect(tauriConfig({ version: '0.4.0-rc.1', platform: 'ios' }).version).toBe('0.4.0')
    expect(tauriConfig({ version: '0.4.0', platform: 'ios' }).version).toBe('0.4.0')
    expect(tauriConfig({ version: '0.4.1-weekly.20261116' }).version).toBe('0.4.1-weekly.20261116')
    expect(tauriConfig({ platform: 'ios' })).toEqual(tauriConfig({}))
    expect(() => tauriConfig({ version: 'next', platform: 'ios' })).toThrow('next')
  })

  test('everything set', () => {
    expect(
      tauriConfig({
        version: '0.2.3-weekly.20261102',
        wixVersion: '0.2.3.5',
        versionCode: 81,
        pubkey: 'PUB',
        hasKey: true,
        thumbprint: 'AB12',
      })
    ).toEqual({
      version: '0.2.3-weekly.20261102',
      bundle: {
        createUpdaterArtifacts: true,
        windows: {
          wix: { version: '0.2.3.5' },
          certificateThumbprint: 'AB12',
          digestAlgorithm: 'sha256',
          timestampUrl: 'http://timestamp.digicert.com',
        },
        android: { versionCode: 81 },
      },
      plugins: { updater: { pubkey: 'PUB' } },
    })
  })
})

describe('updater manifest', () => {
  const files = [
    'RChat_0.3.0_universal.app.tar.gz',
    'RChat_0.3.0_x64-setup.exe',
    'RChat_0.3.0_x64_en-US.msi',
    'rchat_0.3.0_amd64.deb',
    'rchat-0.3.0-1.x86_64.rpm',
    'rchat_0.3.0_amd64.AppImage',
  ].map(name => ({ name, signature: `sig-${name}\n` }))
  const opts = { version: '0.3.0', base: 'https://x/d/0.3.0/', notes: 'n', date: 'd' }

  test('every installer gets a key, and each OS a default', () => {
    const { platforms, version, notes, pub_date } = updaterManifest(files, opts)
    expect({ version, notes, pub_date }).toEqual({ version: '0.3.0', notes: 'n', pub_date: 'd' })
    expect(Object.keys(platforms)).toEqual([
      'darwin-aarch64',
      'darwin-aarch64-app',
      'darwin-x86_64',
      'darwin-x86_64-app',
      'linux-x86_64',
      'linux-x86_64-appimage',
      'linux-x86_64-deb',
      'linux-x86_64-rpm',
      'windows-x86_64',
      'windows-x86_64-msi',
      'windows-x86_64-nsis',
    ])
    expect(platforms['windows-x86_64'].url).toBe('https://x/d/0.3.0/RChat_0.3.0_x64-setup.exe')
    expect(platforms['linux-x86_64'].signature).toBe('sig-rchat_0.3.0_amd64.AppImage')
    expect(platforms['darwin-x86_64']).toEqual(platforms['darwin-aarch64'])
  })

  test('incomplete sets, duplicate targets and mismatched versions cannot publish', () => {
    for (const file of files) {
      expect(() =>
        updaterManifest(
          files.filter(f => f !== file),
          opts
        )
      ).toThrow(file.name)
      expect(() => updaterManifest([...files, file], opts)).toThrow('Duplicate')
      expect(() => updaterManifest([{ ...file, signature: ' ' }, ...files], opts)).toThrow(
        'unsigned'
      )
    }
    for (const name of ['../rchat_0.3.0_amd64.AppImage', 'RChat_0.3.1_x64-setup.exe', 'client.zip'])
      expect(() => updaterManifest([...files, { name, signature: 's' }], opts)).toThrow(
        'Unexpected'
      )
  })

  test('only full releases require rpm and weekly URLs point at dated packages', () => {
    const version = '0.3.1-weekly.20261116'
    const weekly = Object.keys(updateTargets(version)).map(name => ({ name, signature: 's' }))
    const { platforms } = updaterManifest(weekly, {
      ...opts,
      version,
      base: 'https://x/d/weekly-2026-11-16/',
    })
    expect(platforms['linux-x86_64-rpm']).toBeUndefined()
    expect(platforms['windows-x86_64'].url).toBe(
      'https://x/d/weekly-2026-11-16/RChat_0.3.1-weekly.20261116_x64-setup.exe'
    )
  })

  test('publication independently binds every exact target and default alias to this release', () => {
    const release = {
      repo: 'RobbyV2/RChat',
      version: opts.version,
      tag: opts.version,
      channel: 'stable',
    } as const
    const base = `https://github.com/${release.repo}/releases/download/${release.tag}/`
    const manifest = updaterManifest(files, { ...opts, base })
    expect(
      packagesFor(manifest, release)
        .map(p => p.name)
        .sort()
    ).toEqual(files.map(f => f.name).sort())
    const target = 'windows-x86_64'
    const original = manifest.platforms[target]
    for (const patch of [
      { url: 'file:///tmp/package.exe' },
      { url: original.url.replace('RobbyV2', 'somebody') },
      { url: original.url.replace('/0.3.0/', '/0.2.0/') },
      { url: manifest.platforms['windows-x86_64-msi'].url },
      { signature: 'different alias' },
    ]) {
      const platforms = { ...manifest.platforms, [target]: { ...original, ...patch } }
      expect(() => packagesFor({ ...manifest, platforms }, release)).toThrow(target)
    }
    const extra = { ...manifest.platforms, unexpected: original }
    expect(() => packagesFor({ ...manifest, platforms: extra }, release)).toThrow('Unexpected')
    expect(() => packagesFor({ ...manifest, platforms: {} }, release)).toThrow(
      'Invalid updater target'
    )
    expect(() => packagesFor(manifest, { ...release, tag: 'weekly' })).toThrow('tag')
  })

  test('a weekly pointer binds the calendar date to the channel and signed version', () => {
    const repo = 'RobbyV2/RChat'
    const version = '0.3.1-weekly.20240229'
    const weekly = { channel: 'weekly', repo, version, tag: 'weekly-2024-02-29' } as const
    const packages = Object.keys(updateTargets(version)).map(name => ({ name, signature: 's' }))
    const manifest = updaterManifest(packages, {
      ...opts,
      version,
      base: `https://github.com/${repo}/releases/download/${weekly.tag}/`,
    })
    expect(packagesFor(manifest, weekly)).toHaveLength(packages.length)
    expect(() => packagesFor(manifest, { ...weekly, channel: 'stable' })).toThrow('tag')
    expect(() => packagesFor(manifest, { ...weekly, tag: 'weekly' })).toThrow('tag')
    const impossible = '0.3.1-weekly.20260229'
    expect(() =>
      packagesFor(
        { ...manifest, version: impossible },
        {
          ...weekly,
          tag: 'weekly-2026-02-29',
          version: impossible,
        }
      )
    ).toThrow('tag')
    // Explicit tags are published as their own pre-release, even with a weekly suffix.
    const tagged = updaterManifest(packages, {
      ...opts,
      version,
      base: `https://github.com/${repo}/releases/download/${version}/`,
    })
    expect(packagesFor(tagged, { channel: 'stable', repo, tag: version, version })).toHaveLength(
      packages.length
    )
  })

  test('invalid public material fails before accessing a package', async () => {
    for (const encoded of ['', '!', 'abcd', 'A'.repeat(8193)]) {
      await expect(
        verifyPackage('unused', encoded, encoded, opts.version, files[0].name)
      ).rejects.toThrow('Invalid updater')
    }
  })

  test('the publish job verifies each signed package before uploading', () => {
    const workflow = readFileSync(
      join(import.meta.dir, '..', '.github/workflows/release.yml'),
      'utf8'
    )
    const verify = workflow.indexOf('node scripts/verify_updates.mjs dist')
    expect(verify).toBeGreaterThan(workflow.indexOf('bun scripts/release.ts updater dist'))
    expect(verify).toBeLessThan(workflow.indexOf('- name: Stable release'))
    expect(workflow).toContain('UPDATER_PUBKEY: ${{ vars.TAURI_UPDATER_PUBKEY }}')
  })
})

describe('command-line downloads', () => {
  const root = join(import.meta.dir, '..')
  const fixture = `#!/bin/sh
case "$1" in
  completion) printf 'complete %s' "$2" ;;
  man)
    test "$2" = --out || exit 1
    mkdir -p "$3"
    umask 077
    printf 'Manual' > "$3/rchat-cli.1"
    printf 'Accounts' > "$3/rchat-cli-account.1"
    ;;
  *) exit 1 ;;
esac
`
  const run = (target: string, source: string, dist: string) =>
    spawnSync(process.execPath, [join(root, 'scripts/release.ts'), 'cli', target, source, dist], {
      env: { ...process.env, VERSION: '0.3.0' },
      encoding: 'utf8',
    })

  for (const target of ['linux-x86_64', 'linux-aarch64', 'macos-universal', 'windows-x86_64']) {
    const windows = target.startsWith('windows-')
    test.skipIf(windows && !Bun.which('7z'))(
      `the ${target} CLI archive has just the distributable files`,
      () => {
        const dir = mkdtempSync(join(tmpdir(), 'rchat-release-cli-'))
        try {
          const binary = windows ? 'rchat-cli.exe' : 'rchat-cli'
          const source = join(dir, binary)
          const dist = join(dir, 'dist')
          writeFileSync(source, fixture, { mode: 0o755 })
          writeFileSync(join(dir, 'account.db'), 'private')
          expect(run(target, source, dist).status).toBe(0)
          const name = `rchat-cli_0.3.0_${target.replace('-', '_')}.${windows ? 'zip' : 'tar.gz'}`
          expect(readdirSync(dist)).toEqual([name])
          const check = spawnSync(
            'python3',
            [
              '-I',
              '-c',
              `
import pathlib, sys, tarfile, zipfile
path, binary, source = sys.argv[1:]
completions = {
    'rchat-cli.bash': 'bash', '_rchat-cli': 'zsh', 'rchat-cli.fish': 'fish',
    'rchat-cli.ps1': 'powershell', 'rchat-cli.elv': 'elvish',
}
expected = {binary: pathlib.Path(source).read_bytes(), 'man/rchat-cli.1': b'Manual',
            'man/rchat-cli-account.1': b'Accounts'}
for name, shell in completions.items():
    expected['completions/' + name] = ('complete ' + shell).encode()
files = sorted([*expected, 'LICENSE', 'README.txt'])
if path.endswith('.zip'):
    with zipfile.ZipFile(path) as archive:
        assert sorted(f.filename for f in archive.infolist() if not f.is_dir()) == files
        for name, contents in expected.items():
            assert archive.read(name) == contents
else:
    with tarfile.open(path) as archive:
        assert sorted(f.name for f in archive if not f.isdir()) == files
        for name, contents in expected.items():
            assert archive.extractfile(name).read() == contents
            assert archive.getmember(name).mode & 0o444 == 0o444
        assert archive.getmember(binary).mode & 0o111 == 0o111
`,
              join(dist, name),
              binary,
              source,
            ],
            { encoding: 'utf8' }
          )
          expect(check.status, check.stderr).toBe(0)
        } finally {
          rmSync(dir, { recursive: true, force: true })
        }
      }
    )
  }

  test('the packager requires a known platform and the matching executable', () => {
    const dir = mkdtempSync(join(tmpdir(), 'rchat-release-cli-'))
    try {
      const source = join(dir, 'rchat-cli')
      writeFileSync(source, 'client')
      const dist = join(dir, 'dist')
      expect(run('other', source, dist).status).not.toBe(0)
      expect(run('windows-x86_64', source, dist).status).not.toBe(0)
      expect(existsSync(dist)).toBe(false)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  test('a documentation failure leaves no staging files and preserves the previous archive', () => {
    const dir = mkdtempSync(join(tmpdir(), 'rchat-release-cli-'))
    try {
      const source = join(dir, 'rchat-cli')
      const dist = join(dir, 'dist')
      mkdirSync(dist)
      const name = 'rchat-cli_0.3.0_linux_x86_64.tar.gz'
      writeFileSync(join(dist, name), 'old')
      writeFileSync(source, '#!/bin/sh\nexit 1\n', { mode: 0o755 })
      expect(run('linux-x86_64', source, dist).status).not.toBe(0)
      expect(readdirSync(dist)).toEqual([name])
      expect(readFileSync(join(dist, name), 'utf8')).toBe('old')
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  test('release runners build the matching CLI and check the packages before publishing', () => {
    const workflow = readFileSync(join(root, '.github/workflows/release.yml'), 'utf8')
    const image = readFileSync(join(root, 'Dockerfile'), 'utf8')
    for (const source of [workflow, image])
      expect(source).toContain(
        '-p rchat-server --bin server -p rchat-cli-core --bin rchat-cli --features rchat-cli-core/serve'
      )
    expect(workflow).toContain('lipo stage/rchat-cli -verify_arch arm64 x86_64')
    expect(workflow).toContain('bun scripts/release.ts cli macos-universal stage/rchat-cli dist')
    const server = workflow.split('\n  server:\n')[1].split('\n  server-macos:\n')[0]
    expect(server).toContain('needs: [meta, desktop]')
    expect(server).toContain('name: client-web')
    expect(server).toContain('RCHAT_CLI_WEB_DIR: ${{ github.workspace }}/cli-web/out')
    expect(server).toContain('test -s cli-web/out/index.html')
    expect(server).toContain('test -s cli-web/out/docs/index.html')
    expect(server).toContain('test -s cli-web/out/sw-manifest.json')
    const embedded = server.split('- name: Check the embedded app from an empty directory')[1]
    expect(embedded).toContain("if: matrix.name == 'linux-x86_64'")
    expect(embedded).toContain('cd "$(mktemp -d)"')
    expect(embedded).toContain('"$cli" serve > server.log')
    expect(embedded).toContain('curl -fsS "$base/docs/"')
    expect(embedded).toContain('cmp - "$export_dir/docs/index.html"')
    expect(embedded).toContain('cmp - "$export_dir/sw-manifest.json"')
    expect(server).toContain('bash packaging/cli/linux.sh "$VERSION" "$NAME" dist')
    expect(server).toContain('"$cli" web --help')
    expect(server).toContain('"$cli" serve --help')
    expect(server).toContain(
      `"$cli" version --verbose | tr -d '\\r' | grep -Fx 'Embedded web client: on'`
    )
    for (const source of [workflow, image])
      expect(source).toContain("rchat-cli version --verbose | grep -Fx 'Embedded web client: on'")
    const step = workflow.split('- name: Checksums')[1].split('sha256sum --')[0]
    expect(step).toContain('linux_x86_64 linux_aarch64 macos_universal')
    expect(step).toContain('rchat-cli_${VERSION}_windows_x86_64.zip')
    expect(image).toContain('/app/target/release/rchat-cli /usr/local/bin/rchat-cli')
    expect(image).toContain('FROM js-builder AS cli-web')
    expect(image).toContain('bun run build:desktop && bun scripts/bundle_docs.ts --built')
    expect(image).toContain('COPY --from=cli-web /app/apps/web/out /cli-web')
    expect(image).toContain('RCHAT_CLI_WEB_DIR=/cli-web')
    expect(image).toContain('install -d -m 0700 -o rchat -g rchat /app/.rchat-cli')
    expect(image).toContain('RUN rchat-cli --help')
    expect(image).toContain('rchat-cli web --help')
    expect(image).toContain('rchat-cli serve --help')
    expect(image).toContain('CMD ["/app/start.sh"]')
  })

  test('checksums require the client, both Android packages and every CLI package on each channel', () => {
    const workflow = readFileSync(join(root, '.github/workflows/release.yml'), 'utf8')
    const checks = workflow
      .split('- name: Checksums')[1]
      .split('- name: Stable release')[0]
      .split('run: |')[1]
    for (const version of ['0.9.0', '0.9.0-rc.1', '0.9.1-weekly.20261228']) {
      const dist = mkdtempSync(join(tmpdir(), 'rchat-cli-checksums-'))
      try {
        const names = [
          `rchat-client_${version}.tar.gz`,
          `RChat_${version}_android.apk`,
          `RChat_${version}_android.aab`,
          `rchat-cli_${version}_linux_x86_64.tar.gz`,
          `rchat-cli_${version}_linux_aarch64.tar.gz`,
          `rchat-cli_${version}_macos_universal.tar.gz`,
          `rchat-cli_${version}_windows_x86_64.zip`,
          `rchat-cli_${version}_amd64.deb`,
          `rchat-cli_${version}_arm64.deb`,
        ]
        if (!version.includes('-'))
          names.push(`rchat-cli_${version}_x86_64.rpm`, `rchat-cli_${version}_aarch64.rpm`)
        const runChecks = () =>
          spawnSync('bash', ['-ec', checks], {
            cwd: dist,
            env: { ...process.env, VERSION: version },
            encoding: 'utf8',
          })
        for (const name of names) writeFileSync(join(dist, name), name)
        for (const name of names) {
          rmSync(join(dist, name))
          expect(runChecks().status, `allowed a release without ${name}`).not.toBe(0)
          writeFileSync(join(dist, name), name)
        }
        const result = runChecks()
        expect(result.status, result.stderr).toBe(0)
        const sums = readFileSync(join(dist, 'SHA256SUMS'), 'utf8')
        for (const name of names)
          expect(sums).toContain(`${createHash('sha256').update(name).digest('hex')}  ${name}\n`)
      } finally {
        rmSync(dist, { recursive: true, force: true })
      }
    }
  })
})

describe('packaging', () => {
  const names = [
    'RChat_0.3.0_x64-setup.exe',
    'RChat_0.3.0_x64_en-US.msi',
    'RChat_0.3.0_universal.dmg',
    'rchat-cli_0.3.0_amd64.deb',
    'rchat-cli_0.3.0_arm64.deb',
    'rchat_0.3.0_amd64.deb',
    'rchat-cli_0.3.0_linux_x86_64.tar.gz',
    'rchat-cli_0.3.0_linux_aarch64.tar.gz',
    'rchat-cli_0.3.0_windows_x86_64.zip',
    'rchat-cli_0.3.0_macos_universal.tar.gz',
  ]
  const values = packagingValues(names, name => `hash-${name}`, {
    version: '0.3.0',
    tag: '0.3.0',
    repo: 'RobbyV2/RChat',
  })

  test('values point at the release assets', () => {
    expect(values.DEB_URL).toBe(
      'https://github.com/RobbyV2/RChat/releases/download/0.3.0/rchat_0.3.0_amd64.deb'
    )
    expect(values.DMG_SHA256).toBe('hash-RChat_0.3.0_universal.dmg')
    expect(values.PKGVER).toBe('0.3.0')
    expect(values.LICENSE_URL).toBe('https://raw.githubusercontent.com/RobbyV2/RChat/0.3.0/LICENSE')
  })

  test('weekly versions are valid pkgver values', () => {
    const weekly = packagingValues([], () => '', {
      version: '0.2.3-weekly.20261102',
      tag: 'weekly-2026-11-02',
      repo: 'RobbyV2/RChat',
    })
    expect(weekly.PKGVER).toBe('0.2.3_weekly.20261102')
  })

  test('the weekly CLI recipe uses dated archives and cannot replace a desktop .deb', () => {
    const version = '0.9.1-weekly.20261228'
    const tag = 'weekly-2026-12-28'
    const files = ['x86_64', 'aarch64'].map(arch => `rchat-cli_${version}_linux_${arch}.tar.gz`)
    const weekly = packagingValues(
      [...files, `rchat-cli_${version}_amd64.deb`],
      name => `hash-${name}`,
      { version, tag, repo: 'RobbyV2/RChat' }
    )
    expect(weekly.DEB_FILE).toBeUndefined()
    const pkg = fill(
      readFileSync(
        join(import.meta.dir, '..', 'packaging/aur/rchat-cli-weekly-bin/PKGBUILD'),
        'utf8'
      ),
      weekly
    )
    expect(pkg).toContain('pkgver=0.9.1_weekly.20261228')
    for (const file of files) {
      expect(pkg).toContain(`releases/download/${tag}/${file}`)
      expect(pkg).toContain(`hash-${file}`)
    }
  })

  test('stable pre-releases get no package manager files', () => {
    expect(templatesFor('stable', true)).toEqual([])
    expect(templatesFor('stable', false).map(t => t.path)).toContain('scoop/rchat.json')
    expect(templatesFor('weekly', true).map(t => t.path)).toEqual([
      'aur/rchat-weekly-bin/PKGBUILD',
      'aur/rchat-cli-weekly-bin/PKGBUILD',
    ])
  })

  test('CLI templates use the archives for their platform and leave the desktop command alone', () => {
    const render = (path: string) =>
      fill(readFileSync(join(import.meta.dir, '..', 'packaging', path), 'utf8'), values)
    const scoop = JSON.parse(render('scoop/rchat-cli.json'))
    expect(scoop.bin).toBe('rchat-cli.exe')
    expect(scoop.architecture['64bit'].url).toEndWith('/0.3.0/rchat-cli_0.3.0_windows_x86_64.zip')
    expect(scoop.architecture['64bit'].hash).toBe('hash-rchat-cli_0.3.0_windows_x86_64.zip')
    const winget = render('winget/RobbyV2.RChat.CLI.installer.yaml')
    expect(winget).toContain('PortableCommandAlias: rchat-cli')
    expect(winget).toContain(scoop.architecture['64bit'].url)
    expect(winget).toContain(scoop.architecture['64bit'].hash)
    const brew = render('homebrew/rchat-cli.rb')
    expect(brew).toContain('hash-rchat-cli_0.3.0_macos_universal.tar.gz')
    for (const name of ['aur/rchat-cli-bin/PKGBUILD', 'aur/rchat-cli-weekly-bin/PKGBUILD']) {
      const pkg = render(name)
      for (const arch of ['x86_64', 'aarch64']) {
        const asset = `rchat-cli_0.3.0_linux_${arch}.tar.gz`
        expect(pkg).toContain(`sha256sums_${arch}=('hash-${asset}')`)
        expect(brew).toContain(`sha256 "hash-${asset}"`)
      }
      expect(pkg).toContain('$pkgdir/usr/bin/rchat-cli')
    }
  })

  test('scoop autoupdate uses the bare tag style', () => {
    const scoop = JSON.parse(
      fill(readFileSync(join(import.meta.dir, '..', 'packaging/scoop/rchat.json'), 'utf8'), values)
    )
    expect(scoop.autoupdate.architecture['64bit'].url).toBe(
      'https://github.com/RobbyV2/RChat/releases/download/$version/RChat_$version_x64-setup.exe#/dl.7z'
    )
    expect(values.NSIS_URL).toBe(
      'https://github.com/RobbyV2/RChat/releases/download/0.3.0/RChat_0.3.0_x64-setup.exe'
    )
  })

  test('Scoop offers associations for this user and never sets a default', () => {
    const manifest = JSON.parse(
      fill(readFileSync(join(import.meta.dir, '..', 'packaging/scoop/rchat.json'), 'utf8'), values)
    )
    expect(manifest.pre_install.join(' ')).toContain('.rchat-scoop')
    expect(manifest.post_install.trimEnd()).toEndWith('-Remove $false')
    expect(manifest.pre_uninstall.trimEnd()).toEndWith('-Remove $true')
    for (const script of [manifest.post_install, manifest.pre_uninstall]) {
      expect(script).toContain('Registry]::CurrentUser')
      expect(script).toContain('OpenWithProgids')
      expect(script).toContain('URLAssociations')
      expect(script).toContain('FileAssociations')
      expect(script).not.toMatch(/LocalMachine|DeleteSubKeyTree|Invoke-Expression|Set-ItemProperty/)
      expect(script).toContain('"{0}" "%1"')
    }
  })

  test('a missing value is an error', () => {
    expect(() => fill('{{NOPE}}', {})).toThrow()
  })

  test('every template fills without leftovers', () => {
    for (const { path } of TEMPLATES) {
      const out = fill(readFileSync(join(import.meta.dir, '..', 'packaging', path), 'utf8'), values)
      expect(out).not.toMatch(/\{\{[A-Z0-9_]+\}\}/)
      if (path.endsWith('.json')) expect(JSON.parse(out).version).toBe('0.3.0')
    }
  })
})

// AltStore and SideStore refuse the install unless the version, the build, the size and the
// permissions in the source equal the IPA's.
describe('altstore source', () => {
  const app = {
    name: 'RChat',
    bundle: 'io.github.robbyv2.rchat',
    description: 'Anonymous Material chat',
    minimum: '16.4',
  }
  const privacy = { NSCameraUsageDescription: 'Turn on your camera in video calls.' }
  const sha256 = 'ab'.repeat(32)
  const input = {
    app,
    appPermissions: { entitlements: [], privacy },
    repo: 'RobbyV2/RChat',
    build: 812,
    size: 5356927,
    sha256,
  }
  const date = '2026-11-16T05:20:31Z'

  test('a stable release', () => {
    const source = altstoreSource({
      ...input,
      channel: 'stable',
      tag: '0.4.0',
      version: '0.4.0',
      file: 'RChat_0.4.0_ios_sideload.ipa',
      date,
    })
    expect(source).toEqual({
      name: 'RChat',
      identifier: 'io.github.robbyv2.rchat.source',
      apps: [
        {
          name: 'RChat',
          bundleIdentifier: 'io.github.robbyv2.rchat',
          developerName: 'RChat',
          localizedDescription: 'Anonymous Material chat',
          iconURL:
            'https://raw.githubusercontent.com/RobbyV2/RChat/0.4.0/apps/desktop/src-tauri/icons/128x128@2x.png',
          versions: [
            {
              version: '0.4.0',
              buildVersion: '0.4.0.812',
              date,
              downloadURL:
                'https://github.com/RobbyV2/RChat/releases/download/0.4.0/RChat_0.4.0_ios_sideload.ipa',
              size: 5356927,
              sha256,
              minOSVersion: '16.4',
            },
          ],
          appPermissions: {
            entitlements: [],
            privacy: { NSCameraUsageDescription: 'Turn on your camera in video calls.' },
          },
        },
      ],
    })
  })

  test('a weekly build has the numeric version, its dated download and its own identifier', () => {
    const source = altstoreSource({
      ...input,
      channel: 'weekly',
      tag: 'weekly-2026-11-16',
      version: '0.4.1-weekly.20261116',
      file: 'RChat_0.4.1-weekly.20261116_ios_sideload.ipa',
      date,
    })
    expect(source.name).toBe('RChat weekly')
    expect(source.identifier).toBe('io.github.robbyv2.rchat.source.weekly')
    expect(source.apps[0].iconURL).toContain('/RobbyV2/RChat/weekly-2026-11-16/')
    expect(source.apps[0].versions).toEqual([
      {
        version: '0.4.1',
        buildVersion: '0.4.1.812',
        date,
        downloadURL:
          'https://github.com/RobbyV2/RChat/releases/download/weekly-2026-11-16/RChat_0.4.1-weekly.20261116_ios_sideload.ipa',
        size: 5356927,
        sha256,
        minOSVersion: '16.4',
      },
    ])
  })

  test('the app facts come from the Tauri config', () => {
    expect(iosApp()).toEqual({
      name: 'RChat',
      bundle: 'io.github.robbyv2.rchat',
      description: 'Anonymous Material chat',
      minimum: '16.4',
    })
  })

  // A binary Info.plist like Xcode's, with one usage string the app's Info.ios.plist does not have
  // and the nested Info.plist every built app carries.
  const usage = {
    NSCameraUsageDescription: 'Turn on your camera in video calls.',
    NSBluetoothAlwaysUsageDescription: 'Added by a plugin at build time.',
  }
  const ipa = (
    path: string,
    info: Record<string, unknown> = { CFBundleName: 'RChat', ...usage },
    share?: 'groups' | 'none' | 'truncated' | 'der-only'
  ) => {
    const code = `
import json, plistlib, struct, sys, zipfile

# Minimal arm64 load command and signature index for reading the entitlement slot.
def executable(entitlements=None):
    signature = struct.pack('>3I', 0xfade0cc0, 12, 0)
    if entitlements is not None:
        xml = plistlib.dumps(entitlements)
        blob = struct.pack('>II', 0xfade7171, 8 + len(xml)) + xml
        slot = 7 if sys.argv[2] == 'der-only' else 5
        signature = struct.pack('>5I', 0xfade0cc0, 20 + len(blob), 1, slot, 20) + blob
    header = struct.pack('<8I', 0xfeedfacf, 0x100000c, 0, 2, 1, 16, 0, 0)
    return header + struct.pack('<4I', 0x1d, 16, 48, len(signature)) + signature

with zipfile.ZipFile(sys.argv[1], 'w') as archive:
    archive.writestr('Payload/RChat.app/LaunchScreen.storyboardc/Info.plist',
        plistlib.dumps({'NSMotionUsageDescription': 'Not the app plist.'}))
    info = json.load(sys.stdin)
    image = executable()
    if sys.argv[2]:
        with open(sys.argv[3], 'rb') as file:
            groups = plistlib.load(file)
        image = executable(groups if sys.argv[2] != 'none' else {})
        if sys.argv[2] == 'truncated':
            image = image[:-12]
        # The share target and plist hint alone do not grant App Groups.
        info['RChatShareGroup'] = groups['com.apple.security.application-groups'][0]
        archive.writestr('Payload/RChat.app/PlugIns/RChatShare.appex/RChatShare', image)
    info['CFBundleExecutable'] = 'RChat'
    archive.writestr('Payload/RChat.app/Info.plist',
        plistlib.dumps(info, fmt=plistlib.FMT_BINARY))
    archive.writestr('Payload/RChat.app/RChat', image)
`
    const groups = join(import.meta.dir, '..', 'apps/desktop/mobile/ios/ShareGroup.entitlements')
    const out = spawnSync('python3', ['-I', '-c', code, path, share ?? '', groups], {
      input: JSON.stringify(info),
      encoding: 'utf8',
    })
    if (out.status !== 0) throw new Error(out.stderr)
  }
  const inDist = (check: (dist: string) => void) => {
    const dist = mkdtempSync(join(tmpdir(), 'rchat-altstore-'))
    try {
      check(dist)
    } finally {
      rmSync(dist, { recursive: true, force: true })
    }
  }
  const stable = { CHANNEL: 'stable', TAG: '0.4.0', VERSION: '0.4.0', BUILD_NUMBER: '7' }
  const run = (dist: string, env: Record<string, string> = stable) =>
    spawnSync(process.execPath, [join(import.meta.dir, 'release.ts'), 'altstore', dist], {
      env: { PATH: process.env.PATH ?? '', GITHUB_REPOSITORY: 'RobbyV2/RChat', ...env },
      encoding: 'utf8',
    })

  test("the usage strings are the IPA's own, in a fixed order", () =>
    inDist(dist => {
      const path = join(dist, 'RChat_0.4.0_ios_sideload.ipa')
      ipa(path)
      expect(Object.entries(ipaPermissions(path).privacy)).toEqual([
        ['NSBluetoothAlwaysUsageDescription', 'Added by a plugin at build time.'],
        ['NSCameraUsageDescription', 'Turn on your camera in video calls.'],
      ])
      ipa(path, { CFBundleName: 'RChat' })
      expect(ipaPermissions(path).privacy).toEqual({})
    }))

  test('the command reads the file: its size, its hash and its usage strings', () =>
    inDist(dist => {
      const path = join(dist, 'RChat_0.4.0_ios_sideload.ipa')
      ipa(path)
      writeFileSync(join(dist, 'RChat_0.4.0_ios.ipa'), 'signed')
      const done = run(dist)
      expect(done.stderr).toBe('')
      const source = JSON.parse(readFileSync(join(dist, 'altstore.json'), 'utf8'))
      const [version] = source.apps[0].versions
      expect(version.size).toBe(statSync(path).size)
      expect(version.sha256).toBe(createHash('sha256').update(readFileSync(path)).digest('hex'))
      expect(version.buildVersion).toBe('0.4.0.7')
      expect(version.downloadURL).toEndWith('/0.4.0/RChat_0.4.0_ios_sideload.ipa')
      expect(version.date).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/)
      expect(source.apps[0].appPermissions).toEqual({
        entitlements: [],
        privacy: {
          NSBluetoothAlwaysUsageDescription: 'Added by a plugin at build time.',
          NSCameraUsageDescription: 'Turn on your camera in video calls.',
        },
      })
    }))

  test('an IPA that cannot be read fails and writes no source file', () =>
    inDist(dist => {
      writeFileSync(join(dist, 'RChat_0.4.0_ios_sideload.ipa'), 'not a zip')
      const done = run(dist)
      expect(done.status).not.toBe(0)
      expect(done.stderr).toContain('RChat_0.4.0_ios_sideload.ipa')
      expect(existsSync(join(dist, 'altstore.json'))).toBe(false)
    }))

  test('the source declares App Groups once and only when present in the signed permissions', () =>
    inDist(dist => {
      const path = join(dist, 'RChat_0.9.1_ios_sideload.ipa')
      for (const share of ['groups', 'none'] as const) {
        ipa(path, undefined, share)
        const done = run(dist, { ...stable, TAG: '0.9.1', VERSION: '0.9.1' })
        expect(done.status).toBe(0)
        const source = JSON.parse(readFileSync(join(dist, 'altstore.json'), 'utf8'))
        expect(source.apps[0].appPermissions).toEqual({
          entitlements: share === 'groups' ? ['com.apple.security.application-groups'] : [],
          privacy: usage,
        })
      }
    }))

  test('unreadable entitlement metadata cannot silently publish an empty permission list', () =>
    inDist(dist => {
      for (const share of ['truncated', 'der-only'] as const) {
        ipa(join(dist, 'RChat_0.4.0_ios_sideload.ipa'), undefined, share)
        expect(run(dist).status).not.toBe(0)
        expect(existsSync(join(dist, 'altstore.json'))).toBe(false)
      }
    }))

  test('without the sideload IPA there is no source file', () =>
    inDist(dist => {
      const done = run(dist)
      expect(done.status).toBe(0)
      expect(existsSync(join(dist, 'altstore.json'))).toBe(false)
    }))

  test('the release writes it before the checksums, with the build number the iOS build got', () => {
    const read = (path: string) => readFileSync(join(import.meta.dir, '..', path), 'utf8')
    const release = read('.github/workflows/release.yml')
    expect(release).toContain('build-number: ${{ needs.meta.outputs.version_code }}')
    const step = release.split('- name: AltStore source\n')[1].split('- name:')[0]
    expect(step).toContain('BUILD_NUMBER: ${{ needs.meta.outputs.version_code }}')
    expect(step).toContain('bun scripts/release.ts altstore dist')
    expect(release.indexOf('- name: AltStore source')).toBeLessThan(
      release.indexOf('- name: Checksums')
    )
    const weekly = release.split('- name: Weekly release')[1].split('- name:')[0]
    expect(weekly).toContain('pointer+=(dist/altstore.json)')
    expect(weekly).toContain('gh release upload weekly "${pointer[@]}" --clobber')
    expect(read('.github/workflows/mobile.yml')).toContain(
      '[ "$build" != "$version.$BUILD_NUMBER" ]'
    )
  })
})
