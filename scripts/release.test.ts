import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { delimiter, join } from 'node:path'
import { BUILDS } from './build_stamp'
import { packagesFor, verifyPackage } from './verify_updates.mjs'
import {
  TEMPLATES,
  altstoreSource,
  appVersion,
  fill,
  iosApp,
  ipaPrivacy,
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

  test('the hosted web build packages static assets into Next standalone output', () => {
    const web = JSON.parse(read('apps/web/package.json')) as {
      scripts?: Record<string, string>
    }
    expect(web.scripts?.build).toContain('bun ../../scripts/prepare_next_standalone.ts')
    const packager = read('scripts/prepare_next_standalone.ts')
    expect(packager).toContain("join(web, '.next', 'static')")
    expect(packager).toContain("join(web, 'public')")
    const recipe = read('jfiles/src/build.just')
    expect(recipe).toContain("-- 'bun run build'")
    expect(recipe).not.toContain('cp -r .next/static')
    expect(recipe).not.toContain('cp -r public')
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
      mkdirSync(out)
      writeFileSync(join(out, 'index.html'), 'Welcome')
      writeFileSync(join(out, '.nojekyll'), '')
      writeFileSync(join(dir, 'outside.txt'), 'exclude')
      for (const version of ['0.3.0', '0.3.1-weekly.20261123']) {
        const dist = join(dir, version)
        const name = `rchat-client_${version}.tar.gz`
        const run = spawnSync(
          process.execPath,
          [join(import.meta.dir, 'release.ts'), 'client', out, dist],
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

describe('packaging', () => {
  const names = [
    'RChat_0.3.0_x64-setup.exe',
    'RChat_0.3.0_x64_en-US.msi',
    'RChat_0.3.0_universal.dmg',
    'rchat_0.3.0_amd64.deb',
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

  test('stable pre-releases get no package manager files', () => {
    expect(templatesFor('stable', true)).toEqual([])
    expect(templatesFor('stable', false).map(t => t.path)).toContain('scoop/rchat.json')
    expect(templatesFor('weekly', true).map(t => t.path)).toEqual(['aur/rchat-weekly-bin/PKGBUILD'])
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
  const input = { app, privacy, repo: 'RobbyV2/RChat', build: 812, size: 5356927, sha256 }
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
    info: Record<string, unknown> = { CFBundleName: 'RChat', ...usage }
  ) => {
    const code = `
import json, plistlib, sys, zipfile
with zipfile.ZipFile(sys.argv[1], 'w') as archive:
    archive.writestr('Payload/RChat.app/LaunchScreen.storyboardc/Info.plist',
        plistlib.dumps({'NSMotionUsageDescription': 'Not the app plist.'}))
    archive.writestr('Payload/RChat.app/Info.plist',
        plistlib.dumps(json.load(sys.stdin), fmt=plistlib.FMT_BINARY))
    archive.writestr('Payload/RChat.app/RChat', 'binary')
`
    const out = spawnSync('python3', ['-I', '-c', code, path], {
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
      expect(Object.entries(ipaPrivacy(path))).toEqual([
        ['NSBluetoothAlwaysUsageDescription', 'Added by a plugin at build time.'],
        ['NSCameraUsageDescription', 'Turn on your camera in video calls.'],
      ])
      ipa(path, { CFBundleName: 'RChat' })
      expect(ipaPrivacy(path)).toEqual({})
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
