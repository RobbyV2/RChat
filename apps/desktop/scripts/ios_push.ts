type Target = {
  type: string
  info?: { path: string; properties?: Record<string, unknown> }
  entitlements?: { path: string; properties?: Record<string, unknown> }
  dependencies?: { target?: string; embed?: boolean }[]
  preBuildScripts?: {
    name?: string
    inputFiles?: string[]
    outputFiles?: string[]
    script?: string
  }[]
}
type Project = {
  targets: Record<string, Target>
  settingGroups?: { app?: { base?: Record<string, string> } }
}

export function iosPushProject(spec: string, environment?: string) {
  if (environment && !['development', 'production'].includes(environment))
    throw new Error('RCHAT_APNS_ENVIRONMENT must be development or production.')
  const project = Bun.YAML.parse(spec) as Project
  const app = Object.values(project.targets).find(t => t.type === 'application')
  if (!app?.entitlements || !app.info) throw new Error('Missing iOS application signing settings.')
  const info = (app.info.properties ??= {})
  const signing = (app.entitlements.properties ??= {})
  const target = 'RChatPushService'
  app.dependencies = (app.dependencies ?? []).filter(d => d.target !== target)
  delete project.targets[target]
  if (!environment) {
    if (info.RChatPushEnvironment) delete signing['aps-environment']
    delete info.RChatPushEnvironment
    if (info.RChatPushAddedGroup === true && info.RChatShareGroup !== info.RChatPushGroup) {
      const groups = signing['com.apple.security.application-groups']
      if (Array.isArray(groups)) {
        const remaining = groups.filter(group => group !== info.RChatPushGroup)
        if (remaining.length) signing['com.apple.security.application-groups'] = remaining
        else delete signing['com.apple.security.application-groups']
      }
    }
    delete info.RChatPushAddedGroup
    delete info.RChatPushGroup
    return Bun.YAML.stringify(project)
  }
  info.RChatPushEnvironment = environment
  signing['aps-environment'] = environment
  app.dependencies.push({ target, embed: true })
  const path = 'PushService'
  const identifier =
    project.settingGroups?.app?.base?.PRODUCT_BUNDLE_IDENTIFIER || 'io.github.robbyv2.rchat'
  const group = 'group.' + identifier
  info.RChatPushGroup = group
  const groups = (signing['com.apple.security.application-groups'] ?? []) as string[]
  if (!groups.includes(group)) info.RChatPushAddedGroup = true
  signing['com.apple.security.application-groups'] = [...new Set([...groups, group])]
  const share = project.targets.RChatShare
  const buildSteps = (share?.preBuildScripts ?? []).map(step => ({
    ...step,
    outputFiles: step.outputFiles?.map(file => file.replace('ShareExtension/', path + '/')),
    script: step.script?.replaceAll('ShareExtension/', path + '/'),
  }))
  const extension = {
    type: 'app-extension',
    platform: 'iOS',
    sources: [{ path, excludes: ['*.plist', '*.entitlements'] }],
    settings: {
      groups: ['app'],
      base: {
        PRODUCT_NAME: target,
        PRODUCT_BUNDLE_IDENTIFIER: identifier + '.push-service',
        SKIP_INSTALL: 'YES',
        APPLICATION_EXTENSION_API_ONLY: 'YES',
        SWIFT_VERSION: '5.0',
      },
    },
    entitlements: {
      path: path + '/Push.entitlements',
      properties: { 'com.apple.security.application-groups': [group] },
    },
    info: {
      path: path + '/Info.plist',
      properties: {
        CFBundleDisplayName: 'RChat',
        RChatPushGroup: group,
        CFBundleShortVersionString: info.CFBundleShortVersionString,
        CFBundleVersion: info.CFBundleVersion,
        NSExtension: {
          NSExtensionPointIdentifier: 'com.apple.usernotifications.service',
          NSExtensionPrincipalClass: '$(PRODUCT_MODULE_NAME).NotificationService',
        },
      },
    },
    preBuildScripts: buildSteps,
  }
  project.targets[target] = extension
  return Bun.YAML.stringify(project)
}
