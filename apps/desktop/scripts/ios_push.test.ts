import { expect, test } from 'bun:test'
import { iosPushProject } from './ios_push'
import { iosShareProject } from './ios_share'

const fixture = Bun.YAML.stringify({
  targets: {
    Chat: {
      type: 'application',
      platform: 'iOS',
      entitlements: {
        path: 'Chat.entitlements',
        properties: { 'com.apple.developer.associated-domains': ['applinks:home.example'] },
      },
      info: {
        path: 'Info.plist',
        properties: { CFBundleVersion: '8', CFBundleShortVersionString: '1' },
      },
      dependencies: [{ target: 'RChatShare', embed: true }],
    },
    RChatShare: {
      type: 'app-extension',
      preBuildScripts: [
        {
          name: 'Match',
          outputFiles: ['$(SRCROOT)/ShareExtension/Info.plist'],
          script: 'read ShareExtension/Info.plist',
        },
      ],
    },
  },
  settingGroups: { app: { base: { PRODUCT_BUNDLE_IDENTIFIER: 'org.example.chat' } } },
})
test('a mobile signing opt-in embeds the preview service with the operator bundle and preserves its other capabilities', () => {
  for (const env of ['development', 'production']) {
    const out = iosPushProject(fixture, env)
    const project = Bun.YAML.parse(out)
    expect(Bun.YAML.parse(iosPushProject(out, env))).toEqual(project)
    expect(project.targets.Chat.entitlements.properties).toEqual({
      'com.apple.developer.associated-domains': ['applinks:home.example'],
      'aps-environment': env,
      'com.apple.security.application-groups': ['group.org.example.chat'],
    })
    expect(project.targets.Chat.info.properties.RChatPushGroup).toBe('group.org.example.chat')
    expect(project.targets.RChatPushService.settings.base.PRODUCT_BUNDLE_IDENTIFIER).toBe(
      'org.example.chat.push-service'
    )
    expect(
      project.targets.RChatPushService.info.properties.NSExtension.NSExtensionPointIdentifier
    ).toBe('com.apple.usernotifications.service')
    expect(project.targets.RChatPushService.preBuildScripts[0].outputFiles).toEqual([
      '$(SRCROOT)/PushService/Info.plist',
    ])
  }
})
test('the stock build has no APNs entitlement, and a fresh patch removes the generated service when disabled', () => {
  expect(Bun.YAML.parse(iosPushProject(fixture)).targets.RChatPushService).toBeUndefined()
  const off = Bun.YAML.parse(iosPushProject(iosPushProject(fixture, 'production')))
  expect(off.targets.RChatPushService).toBeUndefined()
  expect(off.targets.Chat.dependencies).toEqual([{ target: 'RChatShare', embed: true }])
  expect(off.targets.Chat.info.properties.RChatPushEnvironment).toBeUndefined()
  expect(off.targets.Chat.entitlements.properties['aps-environment']).toBeUndefined()
  expect(
    off.targets.Chat.entitlements.properties['com.apple.security.application-groups']
  ).toBeUndefined()
  expect(() => iosPushProject(fixture, 'dev')).toThrow()
})

test('an operator app, share sheet and notification service share its own signing group', () => {
  const shared = iosShareProject(fixture)
  const signed = iosPushProject(shared, 'development')
  const project = Bun.YAML.parse(signed)
  expect(project.targets.RChatShare.settings.base.PRODUCT_BUNDLE_IDENTIFIER).toBe(
    'org.example.chat.share'
  )
  for (const name of ['Chat', 'RChatShare', 'RChatPushService']) {
    expect(
      project.targets[name].entitlements.properties['com.apple.security.application-groups']
    ).toEqual(['group.org.example.chat'])
  }
  expect(project.targets.Chat.info.properties.RChatShareGroup).toBe('group.org.example.chat')
  expect(project.targets.RChatShare.info.properties.RChatShareGroup).toBe('group.org.example.chat')
  const disabled = Bun.YAML.parse(iosPushProject(signed))
  expect(
    disabled.targets.Chat.entitlements.properties['com.apple.security.application-groups']
  ).toEqual(['group.org.example.chat'])
})
