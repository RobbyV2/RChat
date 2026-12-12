import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const start = join(import.meta.dir, '..', 'deploy', 'start.sh')
const postgres = 'postgres://user:private@database/chat'

function launch(env: Record<string, string>, args = ['heroku']) {
  const cwd = mkdtempSync(join(tmpdir(), 'chat-dyno-'))
  try {
    writeFileSync(
      join(cwd, 'server'),
      `#!/bin/sh
printf '%s\\n' "$SERVER_PORT" "$PORT" "$HOST" "$HOSTNAME" "$AUTH_REGISTRATION" "$PGSSLMODE" "$PUBLIC_URL"
`,
      { mode: 0o755 }
    )
    return spawnSync('sh', [start, ...args], {
      cwd,
      env: {
        PATH: '/usr/bin:/bin',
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

describe('Heroku web dyno', () => {
  test('only the server binds the assigned port, including the usual frontend port', () => {
    for (const port of ['42009', '3001']) {
      const run = launch({ PORT: port, HEROKU_APP_DEFAULT_DOMAIN_NAME: 'chat-123.herokuapp.com' })
      expect(run.status).toBe(0)
      expect(run.stdout.split('\n')).toEqual([
        port,
        port === '3001' ? '3002' : '3001',
        '0.0.0.0',
        '127.0.0.1',
        'closed',
        'require',
        'https://chat-123.herokuapp.com',
        '',
      ])
    }
  })

  test('the operator can set the public address and open sign-up after setup', () => {
    const run = launch({
      AUTH_REGISTRATION: 'open',
      PGSSLMODE: 'verify-full',
      PUBLIC_URL: 'https://chat.example.org',
      HEROKU_APP_DEFAULT_DOMAIN_NAME: 'chat-123.herokuapp.com',
    })
    expect(run.stdout).toEndWith('open\nverify-full\nhttps://chat.example.org\n')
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
