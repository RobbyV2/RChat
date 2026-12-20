import { describe, expect, test } from 'bun:test'
import { iosShareProject } from './ios_share'
import { dataRules, insertBlock, launcher, noBackup } from './mobile'

const manifest = `<manifest>
    <uses-permission android:name="android.permission.INTERNET" />
    <application
        android:label="RChat">
    </application>
</manifest>`

describe('mobile project patches', () => {
  test('a block goes before the tag, indented like it', () => {
    const out = insertBlock(manifest, 'permissions', '<application', ['<uses-permission a="b" />'])
    expect(out.split('\n').slice(1, 5)).toEqual([
      '    <uses-permission android:name="android.permission.INTERNET" />',
      '    <!-- rchat: permissions -->',
      '    <uses-permission a="b" />',
      '    <!-- rchat: permissions -->',
    ])
  })

  test('closing tags get the block one level deeper', () => {
    const style = '<resources>\n    <style name="T">\n    </style>\n</resources>'
    const out = insertBlock(style, 'splash', '</style>', ['<item name="x">y</item>'])
    expect(out).toContain('\n        <item name="x">y</item>\n')
  })

  test('running twice replaces the block', () => {
    const once = insertBlock(manifest, 'permissions', '<application', ['<a />'])
    const twice = insertBlock(once, 'permissions', '<application', ['<b />'])
    expect(twice).not.toContain('<a />')
    expect(twice.match(/rchat: permissions/g)?.length).toBe(2)
  })

  test('a missing anchor is an error', () => {
    expect(() => insertBlock(manifest, 'x', '<nothing', [])).toThrow()
  })

  test('the Android activity has a launcher entry', () => {
    const out = launcher(
      manifest.replace(
        '</application>',
        '        <activity>\n        </activity>\n    </application>'
      )
    )
    expect(out).toContain('<action android:name="android.intent.action.MAIN" />')
    expect(out).toContain('<category android:name="android.intent.category.LAUNCHER" />')
    expect(out).toContain('android:exported="true"')
  })

  test('the app keeps its data out of backups and transfers, once however often it runs', () => {
    const backed = manifest.replace('<application', '<application android:allowBackup="true"')
    const once = noBackup(backed)
    expect(noBackup(once)).toBe(once)
    expect(once).not.toContain('allowBackup="true"')
    expect(once.split('\n').slice(2, 7)).toEqual([
      '    <application',
      '        android:label="RChat"',
      '        android:allowBackup="false"',
      '        android:fullBackupContent="false"',
      '        android:dataExtractionRules="@xml/rchat_data_rules">',
    ])
    expect(() => noBackup('<manifest />')).toThrow()
    const rules = dataRules()
    for (const part of ['cloud-backup', 'device-transfer'])
      for (const domain of ['root', 'file', 'database', 'sharedpref', 'external'])
        expect(rules).toMatch(
          new RegExp(`<${part}>[^]*<exclude domain="${domain}" path="\\." />[^]*</${part}>`)
        )
  })
})

test('iOS share target embeds once, preserves host entitlements and provisions both containers', () => {
  const spec = JSON.stringify({
    targets: {
      RChat_iOS: {
        type: 'application',
        platform: 'iOS',
        dependencies: [{ sdk: 'UIKit.framework' }],
        entitlements: { path: 'RChat.entitlements' },
        info: {
          path: 'RChat/Info.plist',
          properties: { CFBundleVersion: '12', CFBundleShortVersionString: '1.2.0' },
        },
      },
    },
    settingGroups: { app: { base: {} } },
  })
  const first = iosShareProject(spec, () => ({
    'com.apple.developer.associated-domains': ['applinks:rchat.example'],
  }))
  const twice = Bun.YAML.parse(iosShareProject(first))
  expect(twice).toEqual(Bun.YAML.parse(first))
  expect(twice).toMatchObject({
    targets: {
      RChat_iOS: {
        dependencies: [{ sdk: 'UIKit.framework' }, { target: 'RChatShare', embed: true }],
        entitlements: {
          properties: {
            'com.apple.security.application-groups': ['group.io.github.robbyv2.rchat'],
            'com.apple.developer.associated-domains': ['applinks:rchat.example'],
          },
        },
      },
      RChatShare: {
        type: 'app-extension',
        entitlements: {
          properties: {
            'com.apple.security.application-groups': ['group.io.github.robbyv2.rchat'],
          },
        },
        info: {
          properties: { NSExtension: { NSExtensionPointIdentifier: 'com.apple.share-services' } },
        },
      },
    },
  })
})
