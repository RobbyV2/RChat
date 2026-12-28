// Release helpers for .github/workflows/release.yml and desktop.yml.
//
//   bun scripts/release.ts meta                 release channel, version and tags (key=value lines)
//   bun scripts/release.ts tauri-config <out>   per-build Tauri config overrides (JSON file)
//   bun scripts/release.ts client <out> <dist>  archive the client-only static export
//   bun scripts/release.ts cli <target> <binary> <dist>  package the command-line client
//   bun scripts/release.ts updater <dist>       Tauri updater manifest dist/latest.json
//   bun scripts/release.ts packaging <dist> <out>  winget, scoop, Homebrew and AUR files
//   bun scripts/release.ts altstore <dist>      AltStore and SideStore source dist/altstore.json
//
// Inputs come from the environment, so the workflows only pass what they know.

import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  chmodSync,
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { basename, dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { updateTargets } from './update_targets.mjs'

export { updateTargets }

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..')

const SEMVER = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$/

const CLI_TARGETS = {
  'linux-x86_64': 'CLI_LINUX_X64',
  'linux-aarch64': 'CLI_LINUX_ARM64',
  'macos-universal': 'CLI_MAC',
  'windows-x86_64': 'CLI_WINDOWS',
} as const

function cliArchive(version: string, target: string) {
  if (!SEMVER.test(version) || !Object.hasOwn(CLI_TARGETS, target))
    throw new Error('Invalid CLI version or target')
  const ext = target.startsWith('windows-') ? 'zip' : 'tar.gz'
  return `rchat-cli_${version}_${target.replace('-', '_')}.${ext}`
}

const completions = {
  bash: 'rchat-cli.bash',
  zsh: '_rchat-cli',
  fish: 'rchat-cli.fish',
  powershell: 'rchat-cli.ps1',
  elvish: 'rchat-cli.elv',
}

// Ask the packaged executable for its exact command tree, including serve and
// the API operations that shipped with this version.
function cliDocs(binary: string, stage: string) {
  const dir = join(stage, 'completions')
  mkdirSync(dir)
  for (const [shell, name] of Object.entries(completions)) {
    const result = spawnSync(binary, ['completion', shell], { maxBuffer: 32 * 1024 * 1024 })
    if (result.error || result.status !== 0 || !result.stdout.length)
      throw result.error ?? new Error(`Could not generate ${shell} completions`)
    writeFileSync(join(dir, name), result.stdout)
  }
  const man = join(stage, 'man')
  const result = spawnSync(binary, ['man', '--out', man], { stdio: 'inherit' })
  if (result.error || result.status !== 0 || !existsSync(join(man, 'rchat-cli.1')))
    throw result.error ?? new Error('Could not generate the CLI manual')
  for (const name of readdirSync(man)) {
    const path = join(man, name)
    const info = lstatSync(path)
    if (!/^rchat-cli(?:-[a-z0-9-]+)?\.1$/.test(name) || !info.isFile() || !info.size)
      throw new Error(`Unexpected CLI manual file: ${name}`)
    // The CLI creates its output privately. Installed pages must be readable by all users.
    chmodSync(path, 0o644)
  }
}

// A new staging directory also prevents 7-Zip updating a previous archive in place.
function packageCli(version: string, target: string, source: string, dist: string) {
  const file = cliArchive(version, target)
  const zipped = file.endsWith('.zip')
  const binary = zipped ? 'rchat-cli.exe' : 'rchat-cli'
  const info = lstatSync(source)
  if (basename(source) !== binary || !info.isFile() || !info.size)
    throw new Error(`Missing CLI binary: ${binary}`)
  mkdirSync(dist, { recursive: true })
  const stage = mkdtempSync(join(dist, '.cli-'))
  try {
    copyFileSync(source, join(stage, binary))
    chmodSync(join(stage, binary), 0o755)
    copyFileSync(join(root, 'LICENSE'), join(stage, 'LICENSE'))
    copyFileSync(join(root, 'packaging/cli/README.txt'), join(stage, 'README.txt'))
    cliDocs(resolve(stage, binary), stage)
    const entries = [binary, 'LICENSE', 'README.txt', 'man', 'completions']
    const archiver = zipped ? '7z' : 'tar'
    const args = zipped ? ['a', file, ...entries] : ['-czf', file, ...entries]
    const result = spawnSync(archiver, args, { cwd: stage, stdio: 'inherit' })
    if (result.error || result.status !== 0)
      throw result.error ?? new Error(`Could not archive ${binary}`)
    renameSync(join(stage, file), join(dist, file))
  } finally {
    rmSync(stage, { recursive: true, force: true })
  }
}

export type Meta = {
  channel: 'stable' | 'weekly'
  version: string
  tag: string
  title: string
  prerelease: boolean
  wixVersion: string
  dockerTags: string[]
  linuxBundles: string
  versionCode: number
}

type MetaInput = {
  refType: string
  refName: string
  base: string
  date: string
  runNumber: number
}

// RPM refuses a hyphen in Version, so versions with a pre-release part only get a .deb.
// versionCode is the Android build number; the run number keeps it increasing across channels.
export const releaseMeta = ({ refType, refName, base, date, runNumber }: MetaInput): Meta => {
  const build = runNumber % 65535
  if (refType === 'tag') {
    const m = SEMVER.exec(refName)
    if (!m) throw new Error(`Not a release tag (want 1.2.3 or 1.2.3-rc.1): ${refName}`)
    const prerelease = m[4] !== undefined
    return {
      channel: 'stable',
      version: refName,
      tag: refName,
      title: `RChat ${refName}`,
      prerelease,
      wixVersion: prerelease ? `${m[1]}.${m[2]}.${m[3]}.${build}` : '',
      dockerTags: prerelease ? [refName] : ['latest', refName],
      linuxBundles: prerelease ? 'deb' : 'deb,rpm',
      versionCode: runNumber,
    }
  }
  const m = SEMVER.exec(base)
  if (!m) throw new Error(`Bad base version: ${base}`)
  const next = `${m[1]}.${m[2]}.${Number(m[3]) + 1}`
  return {
    channel: 'weekly',
    version: `${next}-weekly.${date.replaceAll('-', '')}`,
    tag: `weekly-${date}`,
    title: `Weekly ${date}`,
    prerelease: true,
    wixVersion: `${next}.${build}`,
    dockerTags: ['weekly', 'nightly', `weekly-${date}`],
    linuxBundles: 'deb',
    versionCode: runNumber,
  }
}

// CFBundleShortVersionString takes three integers, so iOS builds drop the pre-release part.
export const numericVersion = (version: string) => {
  const m = SEMVER.exec(version)
  if (!m) throw new Error(`Bad version: ${version}`)
  return `${m[1]}.${m[2]}.${m[3]}`
}

type ConfigInput = {
  version?: string
  wixVersion?: string
  versionCode?: number
  pubkey?: string
  hasKey?: boolean
  thumbprint?: string
  channel?: string
  platform?: string
}

// Merged over tauri.conf.json with `--config`. Updater files are only made when both halves of
// the signing key are present, so test and weekly builds without secrets still pass. A stable
// release without them is refused: installed apps update from its latest.json.
export const tauriConfig = ({
  version,
  wixVersion,
  versionCode,
  pubkey,
  hasKey,
  thumbprint,
  channel,
  platform,
}: ConfigInput) => {
  pubkey = pubkey?.trim()
  const sign = Boolean(pubkey && hasKey)
  if (channel === 'weekly' && Boolean(pubkey) !== Boolean(hasKey))
    throw new Error('a weekly release needs both updater keys or neither')
  if (channel === 'stable' && !sign)
    throw new Error('a stable release needs TAURI_SIGNING_PRIVATE_KEY and TAURI_UPDATER_PUBKEY')
  const windows: Record<string, unknown> = {}
  if (wixVersion) windows.wix = { version: wixVersion }
  if (thumbprint) {
    windows.certificateThumbprint = thumbprint
    windows.digestAlgorithm = 'sha256'
    windows.timestampUrl = 'http://timestamp.digicert.com'
  }
  return {
    ...(version ? { version: platform === 'ios' ? numericVersion(version) : version } : {}),
    bundle: {
      createUpdaterArtifacts: sign,
      windows,
      ...(versionCode ? { android: { versionCode } } : {}),
    },
    ...(sign ? { plugins: { updater: { pubkey } } } : {}),
  }
}

type Platform = { signature: string; url: string }

export const updaterManifest = (
  files: { name: string; signature: string }[],
  { version, base, notes, date }: { version: string; base: string; notes: string; date: string }
) => {
  if (!SEMVER.test(version)) throw new Error('Invalid updater version')
  const targets = updateTargets(version)
  const platforms: Record<string, Platform> = {}
  for (const { name, signature } of files) {
    if (!Object.hasOwn(targets, name) || !signature.trim())
      throw new Error(`Unexpected or unsigned updater package: ${name}`)
    const entry = { signature: signature.trim(), url: `${base}${encodeURIComponent(name)}` }
    for (const key of targets[name]) {
      if (platforms[key]) throw new Error(`Duplicate update for ${key}`)
      platforms[key] = entry
    }
  }
  for (const [name, keys] of Object.entries(targets)) {
    if (!platforms[keys[0]]) throw new Error(`Missing signed updater package: ${name}`)
  }
  const sorted = Object.fromEntries(
    Object.entries(platforms).sort(([a], [b]) => a.localeCompare(b))
  )
  return { version, notes, pub_date: date, platforms: sorted }
}

export const fill = (template: string, values: Record<string, string>) =>
  template.replace(/\{\{([A-Z0-9_]+)\}\}/g, (_, key: string) => {
    if (!(key in values)) throw new Error(`No value for {{${key}}}`)
    return values[key]
  })

// Which release asset each template needs, by channel. Paths are under packaging/. Stable
// pre-releases (1.2.3-rc.1) get none: package managers only carry real releases.
export const TEMPLATES: { path: string; channel: Meta['channel']; needs: string[] }[] = [
  { path: 'winget/RobbyV2.RChat.yaml', channel: 'stable', needs: [] },
  { path: 'winget/RobbyV2.RChat.installer.yaml', channel: 'stable', needs: ['NSIS', 'MSI'] },
  { path: 'winget/RobbyV2.RChat.locale.en-US.yaml', channel: 'stable', needs: [] },
  { path: 'scoop/rchat.json', channel: 'stable', needs: ['NSIS'] },
  { path: 'homebrew/rchat.rb', channel: 'stable', needs: ['DMG'] },
  { path: 'aur/rchat-bin/PKGBUILD', channel: 'stable', needs: ['DEB'] },
  { path: 'aur/rchat-weekly-bin/PKGBUILD', channel: 'weekly', needs: ['DEB'] },
  { path: 'winget/RobbyV2.RChat.CLI.yaml', channel: 'stable', needs: ['CLI_WINDOWS'] },
  { path: 'winget/RobbyV2.RChat.CLI.installer.yaml', channel: 'stable', needs: ['CLI_WINDOWS'] },
  { path: 'winget/RobbyV2.RChat.CLI.locale.en-US.yaml', channel: 'stable', needs: ['CLI_WINDOWS'] },
  { path: 'scoop/rchat-cli.json', channel: 'stable', needs: ['CLI_WINDOWS'] },
  {
    path: 'homebrew/rchat-cli.rb',
    channel: 'stable',
    needs: ['CLI_MAC', 'CLI_LINUX_X64', 'CLI_LINUX_ARM64'],
  },
  {
    path: 'aur/rchat-cli-bin/PKGBUILD',
    channel: 'stable',
    needs: ['CLI_LINUX_X64', 'CLI_LINUX_ARM64'],
  },
  {
    path: 'aur/rchat-cli-weekly-bin/PKGBUILD',
    channel: 'weekly',
    needs: ['CLI_LINUX_X64', 'CLI_LINUX_ARM64'],
  },
]

export const templatesFor = (channel: string, prerelease: boolean) =>
  channel === 'stable' && prerelease ? [] : TEMPLATES.filter(t => t.channel === channel)

const ASSETS: Record<string, (name: string) => boolean> = {
  NSIS: name => name.endsWith('-setup.exe'),
  MSI: name => name.endsWith('.msi'),
  DMG: name => name.endsWith('.dmg'),
  DEB: name => name.startsWith('rchat_') && name.endsWith('_amd64.deb'),
}

// The published Scoop manifest is self-contained. Both operations use one registry
// table, with no script download and no install directory interpolated into source.
const scoopScript = (remove: boolean) => {
  const script = readFileSync(join(root, 'packaging/scoop/associations.ps1'), 'utf8')
  return JSON.stringify(fill(script, { REMOVE: remove ? '$true' : '$false' })).slice(1, -1)
}

export const packagingValues = (
  names: string[],
  hash: (name: string) => string,
  { version, tag, repo }: { version: string; tag: string; repo: string }
) => {
  const values: Record<string, string> = {
    VERSION: version,
    PKGVER: version.replaceAll('-', '_'),
    TAG: tag,
    REPO: repo,
    SCOOP_INSTALL: scoopScript(false),
    SCOOP_UNINSTALL: scoopScript(true),
    LICENSE_SHA256: createHash('sha256')
      .update(readFileSync(join(root, 'LICENSE')))
      .digest('hex'),
    LICENSE_URL: `https://raw.githubusercontent.com/${repo}/${tag}/LICENSE`,
  }
  const asset = (key: string, name: string) => {
    values[`${key}_FILE`] = name
    values[`${key}_URL`] = `https://github.com/${repo}/releases/download/${tag}/${name}`
    values[`${key}_SHA256`] = hash(name)
  }
  for (const [key, match] of Object.entries(ASSETS)) {
    const name = names.find(match)
    if (!name) continue
    asset(key, name)
  }
  for (const [target, key] of Object.entries(CLI_TARGETS)) {
    const name = cliArchive(version, target)
    if (names.includes(name)) asset(key, name)
  }
  return values
}

const TAURI = 'apps/desktop/src-tauri'

// What the source says about the iOS app, from the config its build reads.
export const iosApp = () => {
  const config = JSON.parse(readFileSync(join(root, TAURI, 'tauri.conf.json'), 'utf8'))
  return {
    name: config.productName as string,
    bundle: config.identifier as string,
    description: config.bundle.shortDescription as string,
    minimum: config.bundle.iOS.minimumSystemVersion as string,
  }
}

const IPA_PERMISSIONS = `
import json, plistlib, re, struct, sys, zipfile

# The sideload build is one arm64 Mach-O. sideload-ipa.sh gives the containing
# app and the share extension the same App Groups entitlement. Read the actual
# XML entitlement slot from the app that mobile.yml already verified.
def app_groups(image):
    key = 'com.apple.security.application-groups'
    magic, cpu, _, _, count, size = struct.unpack_from('<6I', image)
    if (magic, cpu) != (0xfeedfacf, 0x100000c):
        sys.exit('Expected an arm64 iOS executable.')
    pos = 32
    for _ in range(count):
        command, length = struct.unpack_from('<II', image, pos)
        if length < 8 or pos + length > 32 + size:
            sys.exit('Invalid Mach-O load command.')
        if command == 0x1d:  # LC_CODE_SIGNATURE
            if length != 16:
                sys.exit('Invalid code signature command.')
            offset, length = struct.unpack_from('<II', image, pos + 8)
            break
        pos += length
    else:
        sys.exit('Missing code signature in sideload IPA.')
    signature = image[offset:offset + length]
    magic, size, slots = struct.unpack_from('>III', signature)
    if magic != 0xfade0cc0 or size > len(signature) or 12 + 8 * slots > size:
        sys.exit('Invalid code signature index.')
    has_der = False
    for i in range(slots):
        slot, start = struct.unpack_from('>II', signature, 12 + 8 * i)
        if slot == 7:  # CSSLOT_DER_ENTITLEMENTS
            has_der = True
        if slot != 5:  # CSSLOT_ENTITLEMENTS
            continue
        magic, length = struct.unpack_from('>II', signature, start)
        if magic != 0xfade7171 or length < 8 or start + length > size:
            sys.exit('Invalid entitlement record.')
        groups = plistlib.loads(signature[start + 8:start + length]).get(key, [])
        if not isinstance(groups, list) or not all(isinstance(g, str) and g for g in groups):
            sys.exit('Invalid App Groups entitlement.')
        return [key] if groups else []
    if has_der:
        sys.exit('Missing XML entitlement record for the signed permissions.')
    return []

with zipfile.ZipFile(sys.argv[1]) as archive:
    names = [name for name in archive.namelist() if re.fullmatch(r'Payload/[^/]+\\.app/Info\\.plist', name)]
    if len(names) != 1:
        sys.exit(f'Expected one app in Payload, found {len(names)}.')
    info = plistlib.loads(archive.read(names[0]))
    executable = names[0].removesuffix('Info.plist') + info['CFBundleExecutable']
    entitlements = app_groups(archive.read(executable))
privacy = {key: info[key] for key in sorted(info) if key.endswith('UsageDescription')}
print(json.dumps({'privacy': privacy, 'entitlements': entitlements}))
`

// Read both permissions from the finished IPA. Xcode can add usage strings at build time.
export const ipaPermissions = (
  path: string
): { privacy: Record<string, string>; entitlements: string[] } => {
  const out = spawnSync('python3', ['-I', '-c', IPA_PERMISSIONS, path], { encoding: 'utf8' })
  if (out.status !== 0) throw new Error(`Can't read ${path}: ${out.stderr || out.error?.message}`)
  return JSON.parse(out.stdout)
}

type SourceInput = {
  app: ReturnType<typeof iosApp>
  appPermissions: ReturnType<typeof ipaPermissions>
  channel: string
  repo: string
  tag: string
  version: string
  build: number
  file: string
  size: number
  sha256: string
  date: string
}

// AltStore and SideStore refuse the install unless `version`, `buildVersion`, `size`, `sha256`
// and the permissions equal the IPA's. tauri-cli writes the build as `<version>.<build number>`,
// which mobile.yml checks. The date must have no milliseconds.
export const altstoreSource = ({
  app,
  appPermissions,
  channel,
  repo,
  tag,
  version,
  build,
  file,
  size,
  sha256,
  date,
}: SourceInput) => {
  const numeric = numericVersion(version)
  const weekly = channel === 'weekly'
  return {
    name: weekly ? `${app.name} weekly` : app.name,
    identifier: `${app.bundle}.source${weekly ? '.weekly' : ''}`,
    apps: [
      {
        name: app.name,
        bundleIdentifier: app.bundle,
        developerName: app.name,
        localizedDescription: app.description,
        iconURL: `https://raw.githubusercontent.com/${repo}/${tag}/${TAURI}/icons/128x128@2x.png`,
        versions: [
          {
            version: numeric,
            buildVersion: `${numeric}.${build}`,
            date,
            downloadURL: `https://github.com/${repo}/releases/download/${tag}/${encodeURIComponent(file)}`,
            size,
            sha256,
            minOSVersion: app.minimum,
          },
        ],
        appPermissions,
      },
    ],
  }
}

const sha256 = (path: string) => createHash('sha256').update(readFileSync(path)).digest('hex')

const env = (key: string, fallback?: string) => {
  const value = process.env[key] || fallback
  if (value === undefined) throw new Error(`${key} is not set`)
  return value
}

// The app version lives where Tauri reads it (tauri.conf.json points at this file).
export const appVersion = () =>
  JSON.parse(readFileSync(join(root, 'apps/web/package.json'), 'utf8')).version as string

const main = (args: string[]) => {
  const [command, ...rest] = args
  if (command === 'meta') {
    const base = appVersion()
    const meta = releaseMeta({
      refType: env('GITHUB_REF_TYPE'),
      refName: env('GITHUB_REF_NAME'),
      base,
      date: env('RELEASE_DATE', new Date().toISOString().slice(0, 10)),
      runNumber: Number(env('GITHUB_RUN_NUMBER', '1')),
    })
    if (meta.channel === 'stable' && meta.version.split('-')[0] !== base) {
      console.error(`warning: tag ${meta.tag} differs from apps/web/package.json ${base}`)
    }
    const lines = {
      channel: meta.channel,
      version: meta.version,
      tag: meta.tag,
      title: meta.title,
      prerelease: String(meta.prerelease),
      wix_version: meta.wixVersion,
      docker_tags: meta.dockerTags.join(' '),
      linux_bundles: meta.linuxBundles,
      version_code: String(meta.versionCode),
    }
    console.log(
      Object.entries(lines)
        .map(([k, v]) => `${k}=${v}`)
        .join('\n')
    )
  } else if (command === 'tauri-config') {
    const config = tauriConfig({
      version: process.env.VERSION,
      wixVersion: process.env.WIX_VERSION,
      versionCode: Number(process.env.VERSION_CODE) || undefined,
      pubkey: process.env.UPDATER_PUBKEY,
      hasKey: Boolean(process.env.TAURI_SIGNING_PRIVATE_KEY),
      thumbprint: process.env.WINDOWS_THUMBPRINT,
      channel: process.env.CHANNEL,
      platform: process.env.PLATFORM,
    })
    console.log(
      config.bundle.createUpdaterArtifacts
        ? 'Updater files: signed'
        : 'Updater files: off (needs TAURI_SIGNING_PRIVATE_KEY and the TAURI_UPDATER_PUBKEY variable)'
    )
    writeFileSync(rest[0], JSON.stringify(config, null, 2))
  } else if (command === 'client') {
    const [out, dist] = rest
    const version = env('VERSION')
    if (!SEMVER.test(version)) throw new Error(`Bad version: ${version}`)
    // The checkout may link apps/web/out to its disposable build directory.
    // Archive the export itself, never a symlink to that machine's build tree.
    const source = realpathSync(out)
    if (basename(source) !== 'out' || !statSync(join(source, 'index.html')).isFile())
      throw new Error('Missing exported index.html')
    mkdirSync(dist, { recursive: true })
    const file = join(dist, `rchat-client_${version}.tar.gz`)
    const tar = spawnSync('tar', ['-czf', file, '-C', dirname(source), 'out'], { stdio: 'inherit' })
    if (tar.error || tar.status !== 0)
      throw tar.error ?? new Error('Could not archive static export')
  } else if (command === 'cli') {
    const [target, source, dist] = rest
    packageCli(env('VERSION'), target, source, dist)
  } else if (command === 'updater') {
    const dist = rest[0]
    if (existsSync(join(dist, 'latest.json')))
      throw new Error('Unexpected updater manifest in artifacts')
    const files = readdirSync(dist)
      .filter(name => name.endsWith('.sig'))
      .map(file => {
        const name = file.slice(0, -4)
        const sig = lstatSync(join(dist, file))
        if (!sig.isFile() || sig.size > 8192 || !lstatSync(join(dist, name)).isFile())
          throw new Error(`Invalid signed artifact: ${name}`)
        return { name, signature: readFileSync(join(dist, file), 'utf8') }
      })
    if (!files.length && env('CHANNEL') === 'weekly' && !process.env.UPDATER_PUBKEY) {
      console.log('No .sig files, so no latest.json (updater signing is off).')
      return
    }
    const repo = env('GITHUB_REPOSITORY', 'RobbyV2/RChat')
    const tag = env('TAG')
    const manifest = updaterManifest(files, {
      version: env('VERSION'),
      base: `https://github.com/${repo}/releases/download/${tag}/`,
      notes: env('NOTES', `https://github.com/${repo}/releases/tag/${tag}`),
      date: new Date().toISOString().replace(/\.\d+Z$/, 'Z'),
    })
    writeFileSync(join(dist, 'latest.json'), `${JSON.stringify(manifest, null, 2)}\n`)
    console.log(`latest.json: ${Object.keys(manifest.platforms).join(', ')}`)
  } else if (command === 'packaging') {
    const [dist, out] = rest
    const templates = templatesFor(env('CHANNEL'), process.env.PRERELEASE === 'true')
    if (!templates.length) {
      console.log('Pre-release: no package manager files.')
      return
    }
    const names = readdirSync(dist)
    const values = packagingValues(names, name => sha256(join(dist, name)), {
      version: env('VERSION'),
      tag: env('TAG'),
      repo: env('GITHUB_REPOSITORY', 'RobbyV2/RChat'),
    })
    for (const { path, needs } of templates) {
      const missing = needs.filter(key => !values[`${key}_FILE`])
      if (missing.length) {
        console.log(`skip ${path}: no ${missing.join(', ')} asset`)
        continue
      }
      const target = join(out, path)
      mkdirSync(dirname(target), { recursive: true })
      writeFileSync(target, fill(readFileSync(join(root, 'packaging', path), 'utf8'), values))
      console.log(`wrote ${relative(out, target)}`)
    }
  } else if (command === 'altstore') {
    const dist = rest[0]
    const file = readdirSync(dist).find(name => name.endsWith('_ios_sideload.ipa'))
    if (!file) {
      console.log('No sideload IPA, so no altstore.json.')
      return
    }
    const source = altstoreSource({
      app: iosApp(),
      appPermissions: ipaPermissions(join(dist, file)),
      channel: env('CHANNEL'),
      repo: env('GITHUB_REPOSITORY', 'RobbyV2/RChat'),
      tag: env('TAG'),
      version: env('VERSION'),
      build: Number(env('BUILD_NUMBER')),
      file,
      size: statSync(join(dist, file)).size,
      sha256: sha256(join(dist, file)),
      date: new Date().toISOString().replace(/\.\d+Z$/, 'Z'),
    })
    writeFileSync(join(dist, 'altstore.json'), `${JSON.stringify(source, null, 2)}\n`)
    const [{ version, buildVersion }] = source.apps[0].versions
    console.log(`altstore.json: ${file}, version ${version} (${buildVersion})`)
  } else {
    throw new Error(
      'usage: release.ts meta | tauri-config <out> | client <out> <dist> | cli <target> <binary> <dist> | updater <dist> | packaging <dist> <out> | altstore <dist>'
    )
  }
}

if (import.meta.main) main(process.argv.slice(2))
