import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

const native = join(import.meta.dir, '..', 'apps/desktop/src-tauri')
const read = (path: string) => readFileSync(join(native, path), 'utf8')
const base = JSON.parse(read('tauri.conf.json'))
const linux = JSON.parse(read('tauri.linux.conf.json'))

describe('Linux desktop identity', () => {
  test('the GTK app, launcher, X11 class and hicolor icons use one ID', () => {
    const id = base.identifier
    expect(linux.app.enableGTKAppId).toBe(true)
    const { deb, rpm } = linux.bundle.linux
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
