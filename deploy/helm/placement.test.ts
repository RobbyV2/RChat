import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { resolve } from 'node:path'

const helm = Bun.which('helm')
const chart = resolve(import.meta.dir, 'rchat')
const split = { mode: 'split', existingSecret: 'site' }
const roles = { api: {}, gateway: {}, web: {}, media: {}, jobs: {}, embeds: {}, search: {} }

function render(values: object) {
  return spawnSync(helm!, ['template', 'trial', chart, '-f', '-'], {
    input: JSON.stringify(values),
    encoding: 'utf8',
  })
}

type Manifest = {
  kind: string
  metadata: { name: string }
  data?: Record<string, string>
  spec: {
    strategy?: { type: string }
    template?: {
      spec: {
        hostNetwork?: boolean
        nodeSelector?: Record<string, string>
        affinity?: object
        terminationGracePeriodSeconds: number
      }
    }
  }
}

function resources(values: object) {
  const output = render(values)
  expect(output.status, output.stderr).toBe(0)
  const docs = Bun.YAML.parse(output.stdout) as (Manifest | null)[]
  return (kind: string, name: string) => {
    const doc = docs.find(d => d?.kind === kind && d.metadata.name === 'trial-' + name)
    if (!doc) throw new Error(`Missing ${kind} ${name}`)
    return doc
  }
}

describe.skipIf(!helm)('RChat placement', () => {
  test('a pool can select a read replica without putting URLs in the ConfigMap', () => {
    const affinity = { podAntiAffinity: { preferredDuringSchedulingIgnoredDuringExecution: [] } }
    const site = resources({
      ...split,
      pools: {
        eu: {
          tags: { region: 'eu' },
          roles: { gateway: {} },
          replicaSecret: 'eu-reader',
          affinity,
        },
      },
    })
    const eu = site('Deployment', 'eu-gateway')
    expect(eu.spec.template?.spec.affinity).toEqual(affinity)
    expect(JSON.stringify(eu)).toContain('eu-reader')
    expect(JSON.stringify(site('Deployment', 'gateway'))).not.toContain('eu-reader')
    expect(site('ConfigMap', 'config').data).not.toHaveProperty('DATABASE_REPLICA_URLS')
  })

  test('remote copies get extra drain time and check the certificate against the mounted CA', () => {
    const remote = {
      mode: 'pool',
      pool: 'eu',
      existingSecret: 'site',
      connections: 16,
      allowFrom: ['10.0.1.0/24'],
      router: { kind: 'none' },
      tls: { hostname: 'gw.internal', secretName: 'cert', caConfigMap: 'pool-ca' },
      roles: { gateway: {} },
      networkPolicy: { egress: 'restricted', egressTo: ['10.1.0.0/16'] },
    }
    const pool = resources(remote)
    expect(pool('ConfigMap', 'config').data?.WS_DRAIN_SECS).toBe('40')
    expect(pool('Deployment', 'gateway').spec.template?.spec.terminationGracePeriodSeconds).toBe(60)
    const probe = JSON.stringify(pool('Pod', 'ready'))
    expect(probe).toContain('--cacert /run/trust/ca.crt')
    expect(probe).toContain('--connect-to gw.internal:3000:trial-gateway:3000')
    expect(probe).not.toContain('-k https')
    const immediate = resources({ ...remote, drain: { seconds: 0 } })
    expect(immediate('ConfigMap', 'config').data?.WS_DRAIN_SECS).toBe('0')
  })

  test('only the pinned relay uses the host network, with a single Valkey peer', () => {
    const value = {
      ...split,
      roles: { ...roles, relay: {} },
      valkey: { bundled: true },
      env: { RELAY_PUBLIC_IP: '203.0.113.1' },
      relay: { nodeSelector: { node: 'turn' }, nodeCidr: '10.1.1.1/32' },
    }
    const site = resources(value)
    const relay = site('Deployment', 'relay')
    expect(relay.spec.strategy?.type).toBe('Recreate')
    expect(relay.spec.template?.spec.hostNetwork).toBe(true)
    expect(relay.spec.template?.spec.nodeSelector).toEqual({ node: 'turn' })
    expect(site('Deployment', 'api').spec.template?.spec.hostNetwork).toBeUndefined()
    expect(JSON.stringify(site('NetworkPolicy', 'valkey'))).toContain('10.1.1.1/32')
    expect(render({ ...value, relay: {} }).stderr).toContain('relay.nodeSelector')
  })

  test('the media server exposes only its UDP port and cannot surge or autoscale', () => {
    const value = {
      ...split,
      roles: { ...roles, sfu: {} },
      sfu: { nodeSelector: { node: 'voice' } },
      env: { SFU_PUBLIC_IP: '203.0.113.8', SFU_PORT: 10015 },
    }
    const site = resources(value)
    const sfu = site('Deployment', 'sfu')
    expect(sfu.spec.strategy?.type).toBe('Recreate')
    expect(JSON.stringify(sfu)).toContain('"hostPort":10015')
    expect(JSON.stringify(site('NetworkPolicy', 'sfu'))).toContain('"port":10015')
    expect(render({ ...value, roles: { ...roles, sfu: { replicas: 2 } } }).stderr).toContain(
      'exactly one sfu'
    )
  })
})
