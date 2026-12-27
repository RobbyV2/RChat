import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'

const chart = resolve(import.meta.dir, '../deploy/helm/rchat')
const helm = Bun.which('helm')
const split = { mode: 'split', existingSecret: 'credentials' }
const endpoints = {
  groups: ['townhall'],
  addresses: ['10.20.0.5'],
  tlsHostname: 'gw.internal',
  connections: 88,
}
const remote = {
  mode: 'pool',
  pool: 'eu',
  existingSecret: 'credentials',
  connections: 88,
  allowFrom: ['10.10.0.0/16'],
  router: { kind: 'none' },
  tls: { hostname: 'gw.internal', secretName: 'gw-tls' },
  roles: { gateway: { autoscale: { min: 2, max: 8 } }, jobs: { replicas: 1 } },
  networkPolicy: { egress: 'restricted', egressTo: ['10.8.0.0/16'] },
}
const gateway = { gateway: { parentRefs: [{ name: 'public' }] } }
const api = 'gateway.networking.k8s.io/v1/HTTPRoute'

type Doc = {
  kind: string
  metadata: { name: string; annotations?: Record<string, string> }
  data?: Record<string, string>
  spec: {
    strategy?: { type: string; rollingUpdate?: { maxSurge: number } }
    template?: {
      spec: {
        terminationGracePeriodSeconds: number
        containers: {
          name: string
          command?: string[]
          env?: { name: string; value?: string }[]
          livenessProbe?: { httpGet: { path: string } }
          readinessProbe?: { httpGet: { scheme: string; path: string } }
        }[]
      }
    }
    behavior?: { scaleDown: { policies: { value: number }[] } }
    ingress?: { from: { ipBlock: { cidr: string } }[] }[]
    endpoints?: { scheme: string }[]
    selector?: object
    rules?: object[]
  }
}

function render(values: object, versions: string[] = []) {
  return spawnSync(
    helm!,
    ['template', 'trial', chart, '--values', '-', ...versions.flatMap(v => ['--api-versions', v])],
    { input: JSON.stringify(values), encoding: 'utf8' }
  )
}

function manifests(values: object, versions?: string[]) {
  const out = render(values, versions)
  if (out.status !== 0) throw new Error(out.stderr || String(out.error))
  const docs = (Bun.YAML.parse(out.stdout) as (Doc | null)[]).filter((d): d is Doc => !!d)
  const one = (kind: string, name?: string) => {
    const found = docs.find(d => d.kind === kind && (!name || d.metadata.name === 'trial-' + name))
    if (!found) throw new Error('Missing ' + kind + ' ' + name)
    return found
  }
  return { docs, one }
}

function checkProbes(docs: Doc[], drain: number) {
  const deployments = docs.filter(doc => doc.kind === 'Deployment')
  let checked = 0
  for (const deployment of deployments) {
    const spec = deployment.spec.template!.spec
    const app = spec.containers[0]
    if (app.name === 'peerjs' || app.name === 'deny') continue
    expect(spec.terminationGracePeriodSeconds).toBeGreaterThanOrEqual(drain + 20)
    expect(app.livenessProbe?.httpGet.path).toBe('/api/v1/health')
    expect(app.readinessProbe?.httpGet.path).toBe('/api/v1/ready')
    checked++
  }
  expect(checked).toBeGreaterThan(0)
}

test('the Kubernetes role manifests allow the default drain and cleanup windows', () => {
  const roles = readFileSync(resolve(chart, '../../k8s/roles.yaml'), 'utf8')
  checkProbes(Bun.YAML.parse(roles) as Doc[], 20)
})

test('the chart rejects all registered secret values in public environment overrides', () => {
  const settings = readFileSync(resolve(import.meta.dir, '../crates/settings/src/items.rs'), 'utf8')
  const names = [...settings.matchAll(/^\s*(\w+): Secret = secret\(\)/gm)].map(m => m[1])
  expect(names).toContain('MESH_MQTT_BROKERS')
  const helpers = readFileSync(resolve(chart, 'templates/_helpers.tpl'), 'utf8')
  const pattern = helpers.match(/define "rchat\.nonsecret"[\s\S]*?regexMatch "([^"]+)" \$name/)
  if (!pattern) throw new Error('Missing env validation')
  const sensitive = new RegExp(pattern[1])
  expect(names.filter(name => !sensitive.test(name))).toEqual([])
  expect(sensitive.test('MESH_MQTT_BROKERS_FILE')).toBe(false)
})

describe.skipIf(!helm)('Kubernetes chart', () => {
  test('private configuration is accepted only through Secrets, including for pools', () => {
    for (const key of ['RCHAT_CONFIG_TOML', 'MESH_MQTT_BROKERS', 'WAKU_NODES']) {
      const env = { [key]: 'private' }
      expect(render({ env }).stderr).toContain(`Keep ${key} in a Secret`)
      const pool = { tags: { region: 'local' }, roles: { jobs: {} }, env }
      expect(render({ ...split, pools: { local: pool } }).stderr).toContain(
        `Keep ${key} in a Secret`
      )
      expect(render({ secrets: env }).status).toBe(0)
    }
  })

  test('the migration job runs before rollout with external stores and credentials', () => {
    const job = manifests(split).one('Job', 'migrate-1')
    expect(job.metadata.annotations?.['helm.sh/hook']).toBe('pre-install,pre-upgrade')
    expect(job.spec.template?.spec.containers[0].command).toEqual(['/app/server', 'db', 'migrate'])
    const { docs } = manifests({ ...split, migrateJob: false })
    expect(docs.some(doc => doc.metadata.name.includes('-migrate-'))).toBe(false)
  }, 15_000)

  test('the probes and grace period track the configured drain for every role', () => {
    checkProbes(manifests({}).docs, 20)
    for (const seconds of [5, 45]) {
      const { docs, one } = manifests({ ...split, drain: { seconds } })
      expect(one('ConfigMap').data?.WS_DRAIN_SECS).toBe(String(seconds))
      checkProbes(docs, seconds)
    }
  })

  test('single copy retains one data volume and never surges', () => {
    const lint = spawnSync(helm!, ['lint', chart], { encoding: 'utf8' })
    expect(lint.status, lint.stderr || lint.stdout).toBe(0)
    const { docs, one } = manifests({})
    expect(one('Deployment', 'all').spec.strategy).toEqual({ type: 'Recreate' })
    expect(one('PersistentVolumeClaim').metadata.annotations?.['helm.sh/resource-policy']).toBe(
      'keep'
    )
    expect(docs.some(d => ['Job', 'HorizontalPodAutoscaler', 'Secret'].includes(d.kind))).toBe(
      false
    )
    expect(JSON.stringify(one('Ingress').spec.rules)).toContain('trial-deny')
    expect(JSON.stringify(one('Ingress').spec.rules)).not.toContain('trial-gateway')
  })

  test('split counts every maximum, including surge and the one-connection web role', () => {
    const { docs, one } = manifests({ ...split, database: { maxConnections: 272 } })
    expect(one('Deployment', 'gateway').spec.strategy?.rollingUpdate?.maxSurge).toBe(1)
    expect(
      one('HorizontalPodAutoscaler', 'gateway').spec.behavior?.scaleDown.policies[0].value
    ).toBe(1)
    const variable = one('Deployment', 'web').spec.template?.spec.containers[0].env?.find(
      e => e.name === 'DATABASE_MAX_CONNECTIONS'
    )
    expect(variable?.value).toBe('1')
    expect(one('Job').metadata.annotations?.['helm.sh/hook']).toContain('pre-upgrade')
    expect(docs.some(d => d.kind === 'HTTPRoute')).toBe(false)
    expect(render({ ...split, database: { maxConnections: 271 } }).stderr).toContain(
      '264 connections'
    )
  })

  test('automatic routing needs both an API and a parent', () => {
    expect(manifests({ router: gateway }).one('Ingress')).toBeDefined()
    expect(manifests({}, [api]).one('Ingress')).toBeDefined()
    const { docs } = manifests({ ...split, router: gateway }, [api])
    const routes = JSON.stringify(docs.filter(d => d.kind === 'HTTPRoute'))
    for (const path of [
      '/api/ws/g',
      '/api/v1/ws/g',
      '/_rchat',
      '/api/internal',
      '/api/v1/internal',
    ])
      expect(routes).toContain(path)
    expect(routes).toContain('trial-deny')
    expect(routes).toContain('trial-gateway')
    const owned = manifests({
      router: { kind: 'gateway', gateway: { create: true, className: 'edge' } },
    })
    expect(owned.one('Gateway')).toBeDefined()
  })

  test('every external pool counts against the same site budget', () => {
    const site = {
      ...split,
      router: gateway,
      pools: {
        big: {
          tags: { pool: 'big' },
          groups: ['main'],
          roles: { gateway: { autoscale: { min: 2, max: 12 } }, jobs: {} },
        },
      },
      externalPools: { eu: endpoints },
    }
    const { docs, one } = manifests({ ...site, database: { maxConnections: 480 } }, [api])
    expect(one('Service', 'remote-eu-ws').spec.selector).toBeUndefined()
    expect(one('EndpointSlice')).toBeDefined()
    expect(one('BackendTLSPolicy')).toBeDefined()
    const routes = JSON.stringify(docs.filter(d => d.kind === 'HTTPRoute'))
    expect(routes).toContain('/api/v1/ws/g/townhall')
    expect(routes).toContain('/api/ws/g/main')
    expect(render({ ...site, database: { maxConnections: 479 } }, [api]).stderr).toContain(
      '472 connections'
    )
    const ingress = manifests({
      ...split,
      externalPools: { eu: { ...endpoints, annotations: { 'site/backend-tls': 'true' } } },
    })
    expect(ingress.one('Ingress', 'remote-eu-ws').metadata.annotations?.['site/backend-tls']).toBe(
      'true'
    )
    expect(
      ingress.one('Ingress', 'routes').metadata.annotations?.['site/backend-tls']
    ).toBeUndefined()
  })

  test('remote gateways listen and scrape over TLS without a public route', () => {
    const { docs, one } = manifests({
      ...remote,
      metrics: { enabled: true, serviceMonitor: true, tokenSecret: 'scraper' },
    })
    expect(one('ServiceMonitor').spec.endpoints?.[0].scheme).toBe('https')
    expect(
      one('Deployment', 'gateway').spec.template?.spec.containers[0].readinessProbe?.httpGet.scheme
    ).toBe('HTTPS')
    expect(one('NetworkPolicy', 'ingress').spec.ingress?.[0].from[0].ipBlock.cidr).toBe(
      '10.10.0.0/16'
    )
    expect(one('ConfigMap').data?.RCHAT_REMOTE).toBe('true')
    expect(docs.some(d => ['Job', 'Ingress', 'HTTPRoute'].includes(d.kind))).toBe(false)
  })

  test('bundled stores and backup credentials stay off the public ConfigMap', () => {
    const { one } = manifests({
      mode: 'split',
      secrets: { VALKEY_PASSWORD: 'private123' },
      database: { bundled: 'cnpg' },
      valkey: { bundled: true },
      backup: {
        postgres: { schedule: '0 1 * * *', credentialsSecret: 'uploader', s3: 's3://chat/backup' },
      },
    })
    expect(one('StatefulSet')).toBeDefined()
    expect(one('Cluster')).toBeDefined()
    expect(JSON.stringify(one('ConfigMap'))).not.toContain('private123')
    const cron = JSON.stringify(one('CronJob'))
    expect(cron).toContain('uploader')
    expect(cron).toContain('trial-pg-app')
    expect(cron).not.toContain('--dbname')
    expect(cron).not.toContain('envFrom')
  })

  test('external backups separate database reads and uploads', () => {
    const postgres = {
      schedule: '0 1 * * *',
      credentialsSecret: 'uploader',
      s3: 's3://chat/backup',
    }
    const backup = (databaseSecret: string) => ({
      ...split,
      backup: { postgres: { ...postgres, databaseSecret } },
    })
    expect(render(backup('')).stderr).toContain('databaseSecret')
    expect(render(backup('uploader')).stderr).toContain('separate Secret')
    const cron = JSON.stringify(manifests(backup('reader')).one('CronJob'))
    expect(cron).toContain('verify-full')
    expect(cron).toContain('reader')
    expect(cron).toContain('uploader')
    expect(cron).not.toContain('credentials')
  })

  test('a gateway with default settings can serve a group', () => {
    const { one } = manifests({
      ...split,
      pools: { local: { tags: { pool: 'local' }, groups: ['shop'], roles: { gateway: {} } } },
    })
    expect(JSON.stringify(one('Ingress'))).toContain('/api/v1/ws/g/shop')
    expect(one('Deployment', 'local-gateway')).toBeDefined()
    expect(
      manifests({ ...remote, roles: { gateway: {} } }).one('Deployment', 'gateway')
    ).toBeDefined()
  })

  test('the projected media identity is absent from the web and edge processes and migration', () => {
    const webIdentity = {
      roleArn: 'arn:aws:iam::123456789012:role/chat-media',
      region: 'eu-west-1',
      bucket: 'media-test',
    }
    const { one } = manifests({ ...split, webIdentity })
    expect(one('ServiceAccount', 'media')).toBeDefined()
    for (const unit of ['api', 'media', 'jobs']) {
      const spec = JSON.stringify(one('Deployment', unit))
      expect(spec).toContain('AWS_WEB_IDENTITY_TOKEN_FILE')
      expect(spec).toContain('https://s3.eu-west-1.amazonaws.com')
      expect(spec).toContain('sts.amazonaws.com')
    }
    for (const unit of ['web', 'peerjs', 'deny', 'gateway', 'embeds', 'search']) {
      expect(JSON.stringify(one('Deployment', unit))).not.toContain('serviceAccountToken')
    }
    expect(JSON.stringify(one('Job'))).not.toContain('serviceAccountToken')
    expect(render({ ...split, webIdentity: { region: 'eu-west-1' } }).status).not.toBe(0)
    expect(render({ ...split, webIdentity, env: { S3_BUCKET: 'override' } }).status).not.toBe(0)
    const networkPolicy = { egress: 'restricted', egressTo: ['10.0.0.0/16'] }
    expect(render({ ...split, webIdentity, networkPolicy }).stderr).toContain('stsCidrs')
    expect(
      manifests({
        ...split,
        webIdentity,
        networkPolicy: { ...networkPolicy, stsCidrs: ['10.1.0.0/16'] },
      }).one('NetworkPolicy', 'egress')
    ).toBeDefined()
  })

  test('mistyped, unsafe or incomplete values fail at install time', () => {
    for (const values of [
      { typo: true },
      { env: { DATABASE_URL: 'secret' } },
      { env: { RCHAT_REMOTE: false } },
      { hostnames: ['other.test'] },
      { mode: 'split' },
      { router: { kind: 'gateway' } },
      { metrics: { peers: '::/0' } },
      { metrics: { enabled: true, serviceMonitor: true } },
      { ...remote, allowFrom: [] },
      { ...remote, connections: 87 },
      { ...remote, router: { kind: 'ingress' } },
      { ...remote, tls: {} },
      {
        ...remote,
        tls: { terminate: 'loadBalancer' },
        service: { type: 'LoadBalancer', platform: 'gke' },
      },
      { ...split, valkey: { bundled: true }, externalPools: { eu: endpoints } },
      { ...split, externalPools: { eu: { ...endpoints, tlsHostname: '' } } },
      { ...split, externalPools: { eu: { ...endpoints, addresses: [] } } },
      {
        ...split,
        pools: {
          a: { tags: { p: 'a' }, groups: ['same'], roles: { gateway: {} } },
          b: { tags: { p: 'b' }, groups: ['same'], roles: { gateway: {} } },
        },
      },
    ])
      expect(render(values).status, JSON.stringify(values)).not.toBe(0)
  })
})
