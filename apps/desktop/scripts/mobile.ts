// Creates the Android or iOS project in `src-tauri/gen` and applies our changes to it.
//
//   bun apps/desktop/scripts/mobile.ts init android|ios   runs `bun run tauri <platform> init`, then patch
//   bun apps/desktop/scripts/mobile.ts patch android|ios  icons, splash, permissions and insets only
//
// The generated projects are never committed; everything that differs from Tauri's template lives
// in `apps/desktop/mobile` and is applied here, so a fresh `init` always gives the same app.

import { iosShareProject } from './ios_share'
import { iosPushProject } from './ios_push'
import { DEFAULT_THEME_COLOR } from '../../web/app/lib/theme/defaults'
import { spawnSync } from 'node:child_process'
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const desktop = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const tauri = join(desktop, 'src-tauri')
const overlay = join(desktop, 'mobile')
const gen = join(tauri, 'gen')
const background = DEFAULT_THEME_COLOR
const logo = resolve(desktop, '../../assets/rchat_r.png')

const run = (args: string[]) => {
  const done = spawnSync('bun', ['run', ...args], { cwd: tauri, stdio: 'inherit' })
  if (done.status !== 0) throw new Error(`bun run ${args.join(' ')} failed`)
}

const read = (path: string) => readFileSync(path, 'utf8')

// Puts `lines` right before `before` (first match) between marker comments; a second run
// replaces the block instead of adding another one.
export const insertBlock = (xml: string, id: string, before: string, lines: string[]) => {
  const mark = `<!-- rchat: ${id} -->`
  const kept = xml.split('\n')
  const out: string[] = []
  let skipping = false
  for (const line of kept) {
    if (line.trim() === mark) {
      skipping = !skipping
      continue
    }
    if (!skipping) out.push(line)
  }
  const at = out.findIndex(line => line.includes(before))
  if (at < 0) throw new Error(`${before} not found`)
  const indent = out[at].match(/^\s*/)?.[0] ?? ''
  const pad = before.startsWith('</') ? `${indent}    ` : indent
  out.splice(at, 0, ...[mark, ...lines, mark].map(line => `${pad}${line}`))
  return out.join('\n')
}

// The app's data never goes into Android's cloud backups or device transfers: end-to-end
// encryption keys stay on the device that made them.
const BACKUP_ATTRS: [string, string][] = [
  ['android:allowBackup', 'false'],
  ['android:fullBackupContent', 'false'],
  ['android:dataExtractionRules', '@xml/rchat_data_rules'],
]

export const noBackup = (xml: string) => {
  const at = xml.indexOf('<application')
  if (at < 0) throw new Error('<application not found')
  const end = xml.indexOf('>', at)
  let tag = xml.slice(at, end)
  for (const [name] of BACKUP_ATTRS) tag = tag.replace(new RegExp(`\\s+${name}="[^"]*"`), '')
  const indent = xml.slice(xml.lastIndexOf('\n', at) + 1, at).match(/^\s*/)?.[0] ?? ''
  const attrs = BACKUP_ATTRS.map(([name, value]) => `\n${indent}    ${name}="${value}"`).join('')
  return xml.slice(0, at) + tag.trimEnd() + attrs + xml.slice(end)
}

const DOMAINS = ['root', 'file', 'database', 'sharedpref', 'external']

export const dataRules = () => {
  const excludes = DOMAINS.map(d => `        <exclude domain="${d}" path="." />`).join('\n')
  return `<?xml version="1.0" encoding="utf-8"?>
<data-extraction-rules>
    <cloud-backup>
${excludes}
    </cloud-backup>
    <device-transfer>
${excludes}
    </device-transfer>
</data-extraction-rules>
`
}

// Keep the generated Android package launchable even when the Tauri template changes its
// default activity filters. The smoke job and normal home-screen launch both use this entry.
export const launcher = (xml: string) => {
  const withFilter = insertBlock(xml, 'launcher', '</activity>', [
    '<intent-filter>',
    '    <action android:name="android.intent.action.MAIN" />',
    '    <category android:name="android.intent.category.LAUNCHER" />',
    '</intent-filter>',
  ])
  const at = withFilter.indexOf('<activity')
  const end = withFilter.indexOf('>', at)
  if (at < 0 || end < 0) throw new Error('<activity not found')
  let tag = withFilter.slice(at, end)
  if (/\bandroid:exported=/.test(tag))
    tag = tag.replace(/\bandroid:exported="[^"]*"/, 'android:exported="true"')
  else tag += ' android:exported="true"'
  return withFilter.slice(0, at) + tag + withFilter.slice(end)
}

const findFile = (dir: string, name: string): string | null => {
  for (const entry of readdirSync(dir)) {
    const path = join(dir, entry)
    if (statSync(path).isDirectory()) {
      const found = findFile(path, name)
      if (found) return found
    } else if (entry === name) return path
  }
  return null
}

// `bun run tauri icon` writes straight into the generated projects that exist; the desktop set it
// also makes goes to a scratch folder next to `icons` and is thrown away.
const icons = () => {
  const scratch = join(tauri, '.mobile-icons')
  try {
    run(['tauri', 'icon', join(overlay, 'icon.json'), '-o', scratch])
  } finally {
    rmSync(scratch, { recursive: true, force: true })
  }
}

const android = () => {
  const project = join(gen, 'android')
  const app = join(project, 'app', 'src', 'main')
  if (!existsSync(app)) throw new Error('Run init first: no Android project in src-tauri/gen')

  const build = join(project, 'app', 'build.gradle.kts')
  writeFileSync(
    build,
    read(build)
      .replace(
        /^android \{/m,
        'extensions.configure<com.android.build.api.dsl.ApplicationExtension> {'
      )
      .replaceAll('JavaVersion.VERSION_1_8', 'JavaVersion.VERSION_17')
      .replaceAll('JvmTarget.JVM_1_8', 'JvmTarget.JVM_17')
  )
  // Each bundled plugin ships its consumer rules. Let Gradle report a missing rule at build time.
  const properties = join(project, 'gradle.properties')
  writeFileSync(
    properties,
    read(properties).replace(/^android\.proguard\.failOnMissingFiles=false\r?\n/m, '')
  )

  const targets = 'library-targets.gradle.kts'
  copyFileSync(join(overlay, 'android', targets), join(project, targets))
  const rootBuild = join(project, 'build.gradle.kts')
  const gradle = read(rootBuild)
  const applyTargets = `apply(from = "${targets}")`
  if (!gradle.includes(applyTargets))
    writeFileSync(rootBuild, `${gradle.trimEnd()}\n\n${applyTargets}\n`)

  const activity = findFile(join(app, 'java'), 'MainActivity.kt')
  if (!activity) throw new Error('MainActivity.kt not found')
  const pkg = read(activity)
    .split('\n')
    .find(line => line.startsWith('package '))
  if (!pkg) throw new Error('MainActivity.kt has no package line')
  writeFileSync(activity, `${pkg}\n\n${read(join(overlay, 'android', 'MainActivity.kt'))}`)

  const manifest = join(app, 'AndroidManifest.xml')
  writeFileSync(
    manifest,
    insertBlock(read(manifest), 'permissions', '<application', [
      '<uses-permission android:name="android.permission.RECORD_AUDIO" />',
      '<uses-permission android:name="android.permission.MODIFY_AUDIO_SETTINGS" />',
      '<uses-permission android:name="android.permission.CAMERA" />',
      '<uses-feature android:name="android.hardware.camera" android:required="false" />',
      '<uses-feature android:name="android.hardware.microphone" android:required="false" />',
    ])
  )

  writeFileSync(manifest, noBackup(read(manifest)))
  const xml = join(app, 'res', 'xml')
  mkdirSync(xml, { recursive: true })
  writeFileSync(join(xml, 'rchat_data_rules.xml'), dataRules())

  writeFileSync(
    manifest,
    insertBlock(read(manifest), 'receive-share', '</activity>', [
      '<intent-filter>',
      '    <action android:name="android.intent.action.SEND" />',
      '    <action android:name="android.intent.action.SEND_MULTIPLE" />',
      '    <category android:name="android.intent.category.DEFAULT" />',
      '    <data android:mimeType="*/*" />',
      '</intent-filter>',
    ])
  )
  writeFileSync(manifest, launcher(read(manifest)))

  // Firebase starts only after this installation has opted in to its configured app.
  if (process.env.RCHAT_FCM_CONFIG || read(manifest).includes('rchat: firebase startup')) {
    writeFileSync(
      manifest,
      insertBlock(
        read(manifest),
        'firebase startup',
        '</application>',
        process.env.RCHAT_FCM_CONFIG
          ? [
              '<provider xmlns:tools="http://schemas.android.com/tools" android:name="com.google.firebase.provider.FirebaseInitProvider" android:authorities="${applicationId}.firebaseinitprovider" tools:node="remove" />',
            ]
          : []
      )
    )
  }

  const values = join(app, 'res', 'values')
  writeFileSync(
    join(values, 'rchat_colors.xml'),
    `<?xml version="1.0" encoding="utf-8"?>\n<resources>\n    <color name="rchat_background">${background}</color>\n</resources>\n`
  )
  for (const folder of ['values', 'values-night']) {
    const themes = join(app, 'res', folder, 'themes.xml')
    if (!existsSync(themes)) continue
    writeFileSync(
      themes,
      insertBlock(read(themes), 'splash', '</style>', [
        '<item name="android:windowBackground">@color/rchat_background</item>',
      ])
    )
  }
}

const ios = () => {
  const apple = join(gen, 'apple')
  if (!existsSync(apple)) throw new Error('Run init first: no iOS project in src-tauri/gen')
  copyFileSync(
    join(overlay, 'ios', 'LaunchScreen.storyboard'),
    join(apple, 'LaunchScreen.storyboard')
  )
  const share = join(apple, 'ShareExtension')
  mkdirSync(share, { recursive: true })
  copyFileSync(
    join(overlay, 'ios', 'ShareExtension', 'ShareViewController.swift'),
    join(share, 'ShareViewController.swift')
  )
  copyFileSync(
    join(desktop, 'plugins/share/ios/Sources/IncomingShare.swift'),
    join(share, 'IncomingShare.swift')
  )
  const notificationEnvironment = process.env.RCHAT_APNS_ENVIRONMENT
  if (notificationEnvironment) {
    const service = join(apple, 'PushService')
    mkdirSync(service, { recursive: true })
    copyFileSync(
      join(overlay, 'ios', 'PushService', 'NotificationService.swift'),
      join(service, 'NotificationService.swift')
    )
    copyFileSync(
      join(desktop, 'plugins/push/ios/Sources/PushState.swift'),
      join(service, 'PushState.swift')
    )
  }
  const spec = join(apple, 'project.yml')
  writeFileSync(
    spec,
    iosPushProject(
      iosShareProject(read(spec), file => {
        const source = join(apple, file)
        if (!existsSync(source)) return {}
        const plist = spawnSync('plutil', ['-convert', 'json', '-o', '-', source], {
          encoding: 'utf8',
        })
        if (plist.status !== 0) throw Error('Could not read the generated app entitlements')
        return JSON.parse(plist.stdout)
      }),
      notificationEnvironment
    )
  )
  const generated = spawnSync('xcodegen', ['generate', '--spec', spec], {
    cwd: apple,
    stdio: 'inherit',
  })
  if (generated.status !== 0) throw Error('Could not generate the iOS share extension target')
  const set = join(apple, 'Assets.xcassets', 'LaunchLogo.imageset')
  mkdirSync(set, { recursive: true })
  copyFileSync(join(overlay, 'ios', 'LaunchLogo.json'), join(set, 'Contents.json'))
  copyFileSync(logo, join(set, 'launch_logo.png'))
}

const main = (argv: string[]) => {
  const [step, platform] = argv
  if (!['init', 'patch'].includes(step) || !['android', 'ios'].includes(platform)) {
    console.error('Usage: bun apps/desktop/scripts/mobile.ts init|patch android|ios')
    process.exit(2)
  }
  if (step === 'init') run(['tauri', platform, 'init', '--ci'])
  icons()
  if (platform === 'android') android()
  else ios()
  console.log(
    `${platform} project ready in ${join(gen, platform === 'android' ? 'android' : 'apple')}`
  )
}

if (import.meta.main) main(process.argv.slice(2))
