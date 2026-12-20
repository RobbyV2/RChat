import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const start = join(import.meta.dir, '..', 'deploy', 'start.sh')
const postgres = 'postgres://user:private@database/chat'

function launch(env: Record<string, string>, args = ['single-port']) {
  const cwd = mkdtempSync(join(tmpdir(), 'rchat-platform-'))
  try {
    writeFileSync(
      join(cwd, 'curl'),
      `#!/bin/sh
printf '%s\\n' "$@" >&2
exit "\${CURL_STATUS:-0}"
`,
      { mode: 0o755 }
    )
    writeFileSync(
      join(cwd, 'server'),
      `#!/bin/sh
if [ "$#" -gt 0 ]; then
  printf '%s\\n' "$@" "$PGSSLMODE"
  exit "\${MIGRATE_STATUS:-0}"
fi
printf '%s\\n' "$SERVER_PORT" "$PORT" "$HOST" "$HOSTNAME" "$AUTH_REGISTRATION" "$PGSSLMODE" "$PUBLIC_URL"
`,
      { mode: 0o755 }
    )
    return spawnSync('sh', [start, ...args], {
      cwd,
      env: {
        PATH: `${cwd}:/usr/bin:/bin`,
        APP_MODE: 'api-only',
        RCHAT_PEERJS: 'off',
        DATABASE_URL: postgres,
        PORT: '42009',
        SERVER_PORT: '3000',
        ...env,
      },
      encoding: 'utf8',
    })
  } finally {
    rmSync(cwd, { recursive: true, force: true })
  }
}

describe('single-port platform deployment', () => {
  test('a release job runs just the migration without a web port and returns its status', () => {
    const env = { RCHAT_SINGLE_PORT: 'true', PORT: '', APP_MODE: 'full', RCHAT_PEERJS: 'on' }
    const run = launch(env, ['migrate'])
    expect(run.status).toBe(0)
    expect(run.stdout).toBe('db\nmigrate\nrequire\n')
    const check = launch({ ...env, PGSSLMODE: 'verify-full', MIGRATE_STATUS: '3' }, [
      'single-port',
      'migrate',
      '--check',
    ])
    expect(check.status).toBe(3)
    expect(check.stdout).toBe('db\nmigrate\n--check\nverify-full\n')
    expect(launch({ ...env, DATABASE_URL: 'local.db' }, ['migrate']).status).toBe(1)
    const local = launch({ DATABASE_URL: 'local.db' }, ['migrate'])
    expect(local.status).toBe(0)
    expect(local.stdout).toBe('db\nmigrate\n\n')
  })

  test('the Docker health check follows the public port and reports curl failures', () => {
    const dockerfile = readFileSync(join(import.meta.dir, '..', 'Dockerfile'), 'utf8')
    expect(dockerfile).toContain('CMD ["/app/start.sh", "healthcheck"]')
    for (const port of ['3001', '42009']) {
      const run = launch({ RCHAT_SINGLE_PORT: 'true', PORT: port }, ['healthcheck'])
      expect(run.status).toBe(0)
      expect(run.stderr).toContain(`http://localhost:${port}/api/health`)
      expect(run.stdout).toBe('')
    }
    const direct = launch({ SERVER_PORT: '9443', TLS_CERT_FILE: 'cert.pem', CURL_STATUS: '22' }, [
      'healthcheck',
    ])
    expect(direct.status).toBe(22)
    expect(direct.stderr).toContain('https://localhost:9443/api/health')
    expect(direct.stdout).toBe('')
  })

  test('a platform can set the mode without changing the image command', () => {
    const run = launch({ RCHAT_SINGLE_PORT: 'true' }, [])
    expect(run.status).toBe(0)
    expect(run.stdout).toStartWith('42009\n3001\n0.0.0.0\n127.0.0.1\n')
  })

  test('only the server binds the assigned port, including the usual frontend port', () => {
    for (const port of ['42009', '3001']) {
      const run = launch({ PORT: port, RCHAT_PLATFORM_DOMAIN: 'chat.example.org' })
      expect(run.status).toBe(0)
      expect(run.stdout.split('\n')).toEqual([
        port,
        port === '3001' ? '3002' : '3001',
        '0.0.0.0',
        '127.0.0.1',
        'closed',
        'require',
        'https://chat.example.org',
        '',
      ])
    }
  })

  test('the operator can set the public address and open sign-up after setup', () => {
    const run = launch({
      AUTH_REGISTRATION: 'open',
      PGSSLMODE: 'verify-full',
      PUBLIC_URL: 'https://chat.example.org',
      RCHAT_PLATFORM_DOMAIN: 'chat.example.org',
    })
    expect(run.stdout).toEndWith('open\nverify-full\nhttps://chat.example.org\n')
  })

  test('a mounted database secret supports PostgreSQL and honors a direct override', () => {
    const dir = mkdtempSync(join(tmpdir(), 'rchat-secret-'))
    const file = join(dir, 'database')
    const env = { RCHAT_SINGLE_PORT: 'true', DATABASE_URL: '', DATABASE_URL_FILE: file }
    try {
      for (const url of [postgres, postgres + '\n']) {
        writeFileSync(file, url)
        expect(launch(env, []).status).toBe(0)
      }
      writeFileSync(file, '/data/rchat.db\n')
      expect(launch(env, []).status).toBe(1)
      expect(launch({ ...env, DATABASE_URL: postgres }, []).status).toBe(0)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  test('an unattached database never uses local disk', () => {
    for (const url of ['', '/data/rchat.db', 'sqlite:///data/chat', 'mysql://user:private@db']) {
      const run = launch({ DATABASE_URL: url })
      expect(run.status).toBe(1)
      expect(run.stderr).toContain('DATABASE_URL')
      expect(run.stderr).not.toContain('private')
      expect(run.stdout).toBe('')
    }
  })

  test('invalid ports fail before any process starts', () => {
    for (const port of ['', '0', '03001', '-1', '65536', '1.2', '3333333333333']) {
      const run = launch({ PORT: port })
      expect(run.status).toBe(1)
      expect(run.stderr).toContain('PORT')
      expect(run.stdout).toBe('')
    }
  })

  test('the standard container keeps its own ports and volumes', () => {
    const run = launch({ DATABASE_URL: 'chat.db', PORT: '3001' }, [])
    expect(run.status).toBe(0)
    expect(run.stdout).toStartWith('3000\n3001\n')
  })
})
