import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import {
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { DEFAULT_THEME_COLOR } from '../apps/web/app/lib/theme/defaults'

const native = join(import.meta.dir, '..', 'apps/desktop/src-tauri')
const read = (path: string) => readFileSync(join(native, path), 'utf8')
const base = JSON.parse(read('tauri.conf.json'))
const linux = JSON.parse(read('tauri.linux.conf.json'))

test('the native window and iOS launch screen match the initial web background', () => {
  expect(DEFAULT_THEME_COLOR).toBe('#000000')
  for (const config of [base, JSON.parse(read('tauri.macos.conf.json'))])
    expect(config.app.windows[0].backgroundColor).toBe(DEFAULT_THEME_COLOR)
  expect(read('../mobile/ios/LaunchScreen.storyboard')).toContain(
    'key="backgroundColor" red="0" green="0" blue="0" alpha="1"'
  )
})

describe('Linux desktop identity', () => {
  test('the GTK app, launcher, X11 class and hicolor icons use one ID', () => {
    const id = base.identifier
    expect(linux.app.enableGTKAppId).toBe(true)
    const { appimage, deb, rpm } = linux.bundle.linux
    expect(appimage.files).toEqual(deb.files)
    expect(deb.files).toEqual(rpm.files)
    const launcher = read(deb.files[`/usr/share/applications/${id}.desktop`])
    expect(launcher).toContain(`StartupWMClass=${id}\n`)
    expect(launcher).toContain(`Icon=${id}\n`)
    expect(launcher).toContain(`Exec=${base.mainBinaryName} %u\n`)
    for (const size of [32, 64, 128, 256]) {
      const file = deb.files[`/usr/share/icons/hicolor/${size}x${size}/apps/${id}.png`]
      const png = readFileSync(join(native, file))
      expect(png.readUInt32BE(16)).toBe(size)
      expect(png.readUInt32BE(20)).toBe(size)
    }
    const old = read(deb.desktopTemplate)
    expect(old).toContain('NoDisplay=true')
    expect(old).toContain('Categories=')
    expect(old).not.toContain('MimeType=')
  })

  test('only the app scheme and settings export are registered', () => {
    const id = base.identifier
    const files = linux.bundle.linux.deb.files
    expect(read(files[`/usr/share/mime/packages/${id}.xml`])).toContain('pattern="*.rchat"')
    expect(read(files[`/usr/share/applications/${id}.desktop`])).toContain(
      'MimeType=x-scheme-handler/rchat;application/x-rchat;\n'
    )
  })

  test('AppStream and the packaged license describe the same application as Tauri', () => {
    const { identifier: id, bundle } = base
    const files = linux.bundle.linux.appimage.files
    const info = read(files[`/usr/share/metainfo/${id}.appdata.xml`])
    expect(info).toContain(`<id>${id}</id>`)
    expect(info).toContain(`<name>${base.productName}</name>`)
    expect(info).toContain(`<launchable type="desktop-id">${id}.desktop</launchable>`)
    expect(info).toContain(`<icon type="stock">${id}</icon>`)
    expect(info).toContain(`<binary>${base.mainBinaryName}</binary>`)
    expect(info).toContain(`<project_license>${bundle.license}</project_license>`)
    expect(info).toContain(`<url type="homepage">${bundle.homepage}</url>`)
    // Ubuntu 22.04's AppStream rejects newer URL types. The homepage already links to the repo.
    expect(info).not.toContain('type="vcs-browser"')
    expect(read(files['/usr/share/doc/rchat/copyright'])).toBe(read(bundle.licenseFile))
  })
})

describe.skipIf(process.platform !== 'linux')('AppImage staging', () => {
  const id = base.identifier
  const plugin = join(native, '../scripts/appimage-output.sh')
  const legacy = 'usr/share/applications/rchat.desktop'
  const launcher = `usr/share/applications/${id}.desktop`
  const icon = `usr/share/icons/hicolor/256x256/apps/${id}.png`
  const build = 'librsvg-2.so.2.48.0'
  const soname = 'librsvg-2.so.2'

  function fixture(check: (app: string, run: () => number | null) => void) {
    const root = mkdtempSync(join(tmpdir(), 'rchat appimage '))
    try {
      const app = join(root, 'rchat.AppDir')
      for (const [path, source] of Object.entries<string>(linux.bundle.linux.appimage.files)) {
        const file = join(app, path)
        mkdirSync(dirname(file), { recursive: true })
        copyFileSync(join(native, source), file)
      }
      copyFileSync(join(native, 'linux/rchat.desktop'), join(app, legacy))
      symlinkSync(legacy, join(app, 'rchat.desktop'))
      symlinkSync(launcher, join(app, id + '.desktop'))
      symlinkSync(icon.replace('256x256', '32x32'), join(app, id + '.png'))
      symlinkSync('rchat.png', join(app, '.DirIcon'))
      for (const file of ['AppRun', 'usr/bin/rchat']) {
        mkdirSync(dirname(join(app, file)), { recursive: true })
        writeFileSync(join(app, file), 'fixture', { mode: 0o755 })
      }
      mkdirSync(join(app, 'usr/lib'))
      // The built-in output plugin receives the normalized AppDir before compression.
      mkdirSync(join(root, 'usr/bin'), { recursive: true })
      writeFileSync(
        join(root, 'usr/bin/linuxdeploy-plugin-appimage'),
        `#!/bin/bash
set -eu
test "$1" = --appdir
test "$2" = "$APPDIR/rchat.AppDir"
test "$LINUXDEPLOY_OUTPUT_VERSION" = 0.9.2-weekly.20261229
test "$LDAI_OUTPUT" = "$OUTPUT"
test ! -v UPDATE_INFORMATION
test -f "$2/${id}.desktop"
test ! -e "$2/rchat.desktop"
`,
        { mode: 0o755 }
      )
      check(
        app,
        () =>
          spawnSync('bash', [plugin, '--appdir', app], {
            env: {
              PATH: '/usr/bin:/bin',
              APPDIR: root,
              OUTPUT: join(root, 'rchat_0.9.2-weekly.20261229_amd64.AppImage'),
              LDAI_OUTPUT: 'unused',
              UPDATE_INFORMATION: 'unused',
            },
          }).status
      )
    } finally {
      rmSync(root, { recursive: true, force: true })
    }
  }

  test('one visible launcher and a full-size icon survive root-only extraction and a second pass', () => {
    fixture((app, run) => {
      for (let i = 0; i < 2; i++) {
        expect(run()).toBe(0)
        expect(readdirSync(app).filter(f => f.endsWith('.desktop'))).toEqual([id + '.desktop'])
        const root = join(app, id + '.desktop')
        expect(lstatSync(root).isFile()).toBe(true)
        const visible = read('linux/' + id + '.desktop').replace('TryExec=rchat\n', '')
        expect(readFileSync(root, 'utf8')).toBe(visible)
        expect(readFileSync(join(app, launcher), 'utf8')).toBe(visible)
        expect(readFileSync(join(app, legacy), 'utf8')).toBe(read('linux/rchat.desktop'))
        expect(readFileSync(join(app, 'AppRun'), 'utf8')).toBe('fixture')
        expect(readlinkSync(join(app, '.DirIcon'))).toBe(id + '.png')
        expect(lstatSync(join(app, id + '.png')).isFile()).toBe(true)
        expect(readFileSync(join(app, '.DirIcon'))).toEqual(readFileSync(join(app, icon)))
      }
    })
  })

  test('only matching regular aliases of one librsvg build become relative symlinks', () => {
    fixture((app, run) => {
      const dirs = ['usr/lib', 'usr/lib64', 'usr/lib/x86_64-linux-gnu'].map(dir => join(app, dir))
      for (const dir of dirs) {
        mkdirSync(dir, { recursive: true })
        for (const lib of [build, soname, 'librsvg-2.so']) writeFileSync(join(dir, lib), 'library')
      }
      writeFileSync(join(dirs[1], build + '.1'), 'other build')
      writeFileSync(join(dirs[2], soname), 'different')
      expect(run()).toBe(0)
      for (const lib of [soname, 'librsvg-2.so']) {
        expect(readlinkSync(join(dirs[0], lib))).toBe(build)
        expect(lstatSync(join(dirs[1], lib)).isFile()).toBe(true)
      }
      expect(readFileSync(join(dirs[2], soname), 'utf8')).toBe('different')
      expect(readlinkSync(join(dirs[2], 'librsvg-2.so'))).toBe(build)
    })
  })

  test('external paths and existing library links are never rewritten', () => {
    fixture((app, run) => {
      const outside = dirname(app)
      const lib = join(app, 'usr/lib')
      for (const dir of [outside, lib]) writeFileSync(join(dir, build), 'library')
      writeFileSync(join(outside, soname), 'library')
      symlinkSync(outside, join(app, 'usr/lib64'))
      symlinkSync(join(outside, soname), join(lib, soname))
      rmSync(join(app, id + '.png'))
      symlinkSync(join(outside, soname), join(app, id + '.png'))
      expect(run()).toBe(0)
      expect(lstatSync(join(outside, soname)).isFile()).toBe(true)
      expect(readFileSync(join(outside, soname), 'utf8')).toBe('library')
      expect(readlinkSync(join(lib, soname))).toBe(join(outside, soname))
      const apps = join(app, 'usr/share/applications')
      renameSync(apps, join(outside, 'apps'))
      symlinkSync(join(outside, 'apps'), apps)
      writeFileSync(join(app, launcher), read('linux/' + id + '.desktop'))
      expect(run()).not.toBe(0)
      expect(readFileSync(join(app, launcher), 'utf8')).toContain('TryExec=rchat')
    })
  })

  test('missing or ambiguous metadata stops the output plugin', () => {
    fixture((app, run) => {
      writeFileSync(join(app, 'other.desktop'), 'other')
      expect(run()).not.toBe(0)
      rmSync(join(app, 'other.desktop'))
      rmSync(join(app, icon))
      expect(run()).not.toBe(0)
      expect(existsSync(join(app, 'rchat.desktop'))).toBe(true)
    })
  })

  test('the wrapper installs only in a private cache and propagates a failed build', () => {
    const root = mkdtempSync(join(tmpdir(), 'rchat tools '))
    try {
      const tool = 'linuxdeploy-07333c6-x86_64.AppImage'
      const output = 'linuxdeploy-plugin-appimage.AppImage'
      const cache = join(root, 'tauri')
      mkdirSync(cache)
      for (const file of [tool, output, 'AppRun-x86_64']) writeFileSync(join(cache, file), 'shared')
      writeFileSync(
        join(root, 'bun'),
        `#!/bin/bash
set -eu
test "$*" = "run tauri bundle --bundles appimage"
cd "$XDG_CACHE_HOME/tauri"
test "$(./${output} --plugin-api-version)" = 0
test "$(./${output} --plugin-type)" = output
test "$(cat AppRun-x86_64)" = shared
test "$(cat ${tool})" = shared
echo patched > "${tool}"
exit 17
`,
        { mode: 0o755 }
      )
      const result = spawnSync(
        'bash',
        [join(native, '../scripts/bundle-linux.sh'), 'bundle', '--bundles', 'appimage'],
        { env: { PATH: root + ':/usr/bin:/bin', XDG_CACHE_HOME: root, RUNNER_TEMP: root } }
      )
      expect(result.status).toBe(17)
      expect(readFileSync(join(cache, tool), 'utf8')).toBe('shared')
      expect(readFileSync(join(cache, output), 'utf8')).toBe('shared')
      expect(readdirSync(root).sort()).toEqual(['bun', 'tauri'])
    } finally {
      rmSync(root, { recursive: true, force: true })
    }
  })
})

describe('desktop export activation', () => {
  test('only the desktop has access to one-use file previews', () => {
    const permissions = JSON.parse(read('capabilities/desktop.json')).permissions
    const mobile = JSON.parse(read('capabilities/mobile.json')).permissions
    for (const action of ['pending', 'preview', 'chunk', 'dismiss']) {
      const grant = `allow-config-${action}`
      expect(permissions).toContain(grant)
      expect(mobile).not.toContain(grant)
      expect(read('build.rs')).toContain(`"config_${action}"`)
      expect(read('src/lib.rs')).toContain(`activation::config_${action}`)
    }
    expect(read('src/lib.rs')).not.toContain('register_all()')
  })

  test('Windows and macOS installers register the same export type as Linux', () => {
    expect(base.bundle.fileAssociations).toBeUndefined()
    for (const platform of ['windows', 'macos']) {
      const bundle = JSON.parse(read(`tauri.${platform}.conf.json`)).bundle
      expect(bundle.fileAssociations).toMatchObject([
        { ext: ['rchat'], mimeType: 'application/x-rchat', role: 'Viewer' },
      ])
    }
    expect(base.plugins['deep-link'].desktop.schemes).toEqual(['rchat'])
  })
})

describe('ownership of desktop integrations', () => {
  test('the macOS traffic lights are centered in the drag strip at every app zoom', () => {
    const [main] = JSON.parse(read('tauri.macos.conf.json')).app.windows
    expect(main).toMatchObject({
      label: 'main',
      decorations: true,
      titleBarStyle: 'Overlay',
      hiddenTitle: true,
    })
    const { x, y } = main.trafficLightPosition
    const css = read('../../web/app/globals.css')
    const height = css.match(/html\[data-chrome='macos'\] \{[^}]*--titlebar-h: (\d+)px/)
    const clearance = css.match(/\.titlebar-clear-mac \{[^}]*padding-inline: max\((\d+)px,/)
    // Both Tao and Wry set the native title bar height to the button height plus y.
    // AppKit centers the buttons in that bar, sharing y between the top and bottom.
    const diameter = 14
    const pitch = 20
    expect(diameter + y).toBe(Number(height?.[1]))
    expect(y).toBeGreaterThan(0)
    expect(x).toBeGreaterThan(0)
    expect(Number(clearance?.[1])).toBeGreaterThan(x + 2 * pitch + diameter)
  })

  test('native menu and AppImage permissions are scoped to their windows and platforms', () => {
    const capability = (name: string) => JSON.parse(read(`capabilities/${name}.json`))
    expect(capability('appimage')).toMatchObject({
      windows: ['main'],
      platforms: ['linux'],
      permissions: ['allow-appimage-menu'],
    })
    expect(capability('titlebar')).toMatchObject({
      windows: ['main'],
      platforms: ['linux', 'windows'],
      permissions: ['allow-app-menu'],
    })
    for (const grant of [
      'allow-installation',
      'allow-locate-installation',
      'allow-take-menu-section',
      'allow-tray-preferences',
      'allow-set-mute-notifications',
    ]) {
      expect(capability('desktop').permissions).toContain(grant)
      expect(capability('mobile').permissions).not.toContain(grant)
    }
  })

  test('NSIS removes its own exact per-user login command only outside updates', () => {
    const { nsis } = JSON.parse(read('tauri.windows.conf.json')).bundle.windows
    const hook = read(nsis.installerHooks)
    expect(base.bundle.windows.nsis.installMode).toBe('currentUser')
    expect(hook).toContain('NSIS_HOOK_POSTUNINSTALL')
    expect(hook).toContain('"/UPDATE"')
    expect(hook).toContain(String.raw`"$INSTDIR\rchat.exe" --autostart`)
    expect(hook).toContain('DeleteRegValue HKCU')
    expect(hook).not.toMatch(/HKLM|DeleteRegKey|RMDir|APPDATA/)
  })

  test('Homebrew cleanup preserves WebKit identities and application data', () => {
    const cask = read('../../../packaging/homebrew/rchat.rb')
    expect(cask).toContain('auto_updates true')
    expect(cask).not.toMatch(/Library\/(Application Support|WebKit)\//)
  })
})

describe('packaged desktop metadata', () => {
  test('all installer inspections run on the built files before collection', () => {
    const workflow = read('../../../.github/workflows/desktop.yml')
    for (const path of ['macos-package.py', 'windows-package.ps1', 'linux-package.sh']) {
      const at = workflow.indexOf('apps/desktop/scripts/' + path)
      const built = Math.max(
        workflow.lastIndexOf('- name: Build\n', at),
        workflow.lastIndexOf('- name: Bundle\n', at)
      )
      expect(built).toBeGreaterThan(0)
      expect(workflow.indexOf('- name: Collect', at)).toBeGreaterThan(at)
    }
    const mac = read('../scripts/macos-package.py')
    expect(mac).toContain(base.identifier)
    expect(mac).toContain('UTExportedTypeDeclarations')
    expect(mac).toContain('"-verify_arch", "arm64", "x86_64"')
    const windows = read('../scripts/windows-package.ps1')
    expect(windows).toContain('$installer.OpenDatabase($msi, 0)')
    expect(windows).toContain('Get-AuthenticodeSignature')
    expect(windows).not.toMatch(/InstallProduct|msiexec|Start-Process/i)
  })
})
