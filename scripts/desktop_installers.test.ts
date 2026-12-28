import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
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
    expect(appimage.files).toEqual(
      Object.fromEntries(Object.entries(deb.files).filter(([path]) => !path.includes('/mime/')))
    )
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
