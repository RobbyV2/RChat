import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { join } from 'node:path'

const flags = (env: Record<string, string>) => {
  const out = spawnSync('bash', [join(import.meta.dir, 'ci-flags.sh')], {
    env: { PATH: process.env.PATH ?? '', EVENT: 'push', REF: 'refs/heads/main', ...env },
    encoding: 'utf8',
  })
  expect(out.status).toBe(0)
  return Object.fromEntries(
    out.stdout
      .trim()
      .split('\n')
      .map(line => line.split('='))
  )
}

const all = { desktop: 'true', mobile: 'true', docker: 'true', e2e: 'true' }

describe('ci flags', () => {
  test('no tags: everything runs', () => {
    expect(flags({ MESSAGE: 'Fix the composer' })).toEqual(all)
  })

  test('each tag skips its part', () => {
    expect(flags({ MESSAGE: 'Docs [skip mobile]' })).toEqual({ ...all, mobile: 'false' })
    expect(flags({ MESSAGE: 'x [skip docker]' })).toEqual({ ...all, docker: 'false' })
    expect(flags({ MESSAGE: 'x [skip e2e]' })).toEqual({ ...all, e2e: 'false' })
  })

  test('skip desktop also skips the smoke run', () => {
    expect(flags({ MESSAGE: 'x [Skip Desktop]' })).toEqual({
      ...all,
      desktop: 'false',
      e2e: 'false',
    })
  })

  test('skip native is desktop and mobile', () => {
    expect(flags({ MESSAGE: 'Title\n\nBody [skip native]' })).toEqual({
      ...all,
      desktop: 'false',
      mobile: 'false',
      e2e: 'false',
    })
  })

  test('ci light keeps only the fast checks', () => {
    expect(flags({ MESSAGE: '[ci light] typo' })).toEqual({
      desktop: 'false',
      mobile: 'false',
      docker: 'false',
      e2e: 'false',
    })
  })

  test('tags without brackets are not flags', () => {
    expect(flags({ MESSAGE: 'Explain skip docker in the README' })).toEqual(all)
  })

  test('labels work like tags, whole names only', () => {
    expect(flags({ LABELS: 'bug, skip docker' })).toEqual({ ...all, docker: 'false' })
    expect(flags({ LABELS: 'ci light' })).toEqual({
      desktop: 'false',
      mobile: 'false',
      docker: 'false',
      e2e: 'false',
    })
    expect(flags({ LABELS: 'do not skip docker' })).toEqual(all)
  })

  test('a push that does not touch the mobile sources skips mobile', () => {
    expect(flags({ MESSAGE: 'x', CHANGED: 'src/db.rs\ndeploy/k8s/relay.yaml' })).toEqual({
      ...all,
      mobile: 'false',
    })
    expect(flags({ MESSAGE: 'x', CHANGED: 'src/db.rs\napps/web/app/page.tsx' })).toEqual(all)
    expect(flags({ MESSAGE: 'x', CHANGED: 'Cargo.lock' })).toEqual(all)
    expect(flags({ MESSAGE: 'x', CHANGED: 'crates/profanity/src/lib.rs' })).toEqual(all)
    for (const path of [
      '.github/actions/next-cache/action.yml',
      '.github/actions/reuse-build/action.yml',
      'scripts/build_stamp.ts',
      'scripts/install-wasm-tools.sh',
      'scripts/wasm_js.ts',
      'scripts/wasm_sw.ts',
      'scripts/bundle_docs.ts',
    ])
      expect(flags({ CHANGED: path })).toEqual(all)
    expect(flags({ MESSAGE: 'x' })).toEqual(all)
    expect(flags({ EVENT: 'workflow_dispatch', CHANGED: 'src/db.rs' })).toEqual(all)
    expect(flags({ EVENT: 'pull_request', CHANGED: 'src/db.rs' })).toEqual(all)
  })

  test('ignored for version tags, the schedule and manual runs', () => {
    expect(flags({ REF: 'refs/tags/0.3.0', MESSAGE: '[ci light]' })).toEqual(all)
    expect(flags({ EVENT: 'schedule', MESSAGE: '[skip native]' })).toEqual(all)
    expect(flags({ EVENT: 'workflow_dispatch', LABELS: 'skip docker' })).toEqual(all)
  })

  test('packaging workflow edits build the affected packages', () => {
    const mobile = '.github/workflows/mobile.yml'
    const desktop = '.github/workflows/desktop.yml'
    const docker = '.github/workflows/docker.yml'
    expect(flags({ CHANGED: mobile })).toEqual({
      ...all,
      desktop: 'false',
      docker: 'false',
      e2e: 'false',
    })
    expect(flags({ CHANGED: desktop })).toEqual({ ...all, mobile: 'false', docker: 'false' })
    expect(flags({ CHANGED: docker })).toEqual({
      ...all,
      desktop: 'false',
      mobile: 'false',
      e2e: 'false',
    })
    expect(flags({ CHANGED: `${mobile}\n${desktop}` })).toEqual({ ...all, docker: 'false' })
    expect(flags({ CHANGED: `${mobile}\napps/web/app/page.tsx` })).toEqual(all)
    expect(flags({ CHANGED: `${mobile}\n${docker}`, LABELS: 'skip docker' })).toEqual({
      ...all,
      desktop: 'false',
      docker: 'false',
      e2e: 'false',
    })
    expect(flags({ CHANGED: mobile, EVENT: 'workflow_dispatch' })).toEqual(all)
  })

  test('an unknown change list and changes to shared build controls exercise every package', () => {
    for (const path of ['', '.github/workflows/ci.yml', 'scripts/ci-flags.sh', 'bunfig.toml'])
      expect(flags({ CHANGED: path })).toEqual(all)
  })

  test('checks and documentation workflows run their own jobs', () => {
    for (const name of ['checks', 'docs']) {
      const workflow = `.github/workflows/${name}.yml`
      expect(flags({ CHANGED: workflow })).toEqual({
        desktop: 'false',
        mobile: 'false',
        docker: 'false',
        e2e: 'false',
      })
      const desktop = '.github/workflows/desktop.yml'
      expect(flags({ CHANGED: `${workflow}\n${desktop}` })).toEqual(flags({ CHANGED: desktop }))
      expect(flags({ CHANGED: `${workflow}\napps/web/app/page.tsx` })).toEqual(all)
      expect(flags({ EVENT: 'workflow_dispatch', CHANGED: workflow })).toEqual(all)
    }
  })
})
