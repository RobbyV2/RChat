import { expect, test } from 'bun:test'

async function run(scenario: 'create' | 'missing' | 'send' | 'cleanup' | 'completed') {
  const deleted: string[] = []
  let created = 0
  let messages = 0
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname
      if (path.endsWith('/messages')) {
        messages++
        return new Response('{}', { status: scenario === 'send' ? 403 : 200 })
      }
      if (request.headers.get('authorization') !== 'Bearer tok-u00000')
        return new Response('', { status: 401 })
      if (path === '/api/v1/servers/big') return Response.json({ channels: [{ id: 99 }] })
      if (request.method === 'DELETE') {
        deleted.push(path.split('/').at(-1)!)
        return new Response('{}', { status: scenario === 'cleanup' ? 500 : 200 })
      }
      if (path.endsWith('/runs')) return Response.json({ runs: [{ outcome: 'ok' }], next: null })
      if (request.method === 'POST') {
        const post = await request.json()
        if (post.body.actions[0].content !== 'metadata') return new Response('', { status: 422 })
        if (scenario === 'create' && created === 1) return new Response('', { status: 400 })
        return Response.json({ id: ++created })
      }
      const automations =
        scenario === 'missing' ? [] : [1, 2].map(id => ({ id, runs: 1, status: 'ok' }))
      return Response.json({ automations })
    },
  })
  try {
    const base = server.url.origin
    const child = Bun.spawn([process.execPath, 'scripts/load/automations.ts'], {
      env: {
        PATH: process.env.PATH,
        BASE: base,
        BASES: base,
        AUTOMATION_MESSAGES: '1',
        AUTOMATION_AUTOMATIONS: '2',
        AUTOMATION_TIMEOUT: '1000',
      },
      stdout: 'pipe',
      stderr: 'pipe',
    })
    const [code, output, errors] = await Promise.all([
      child.exited,
      new Response(child.stdout).text(),
      new Response(child.stderr).text(),
    ])
    expect(errors).toBe('')
    expect(code).toBe(scenario === 'completed' ? 0 : 1)
    expect(output.includes('queue complete=true')).toBe(['cleanup', 'completed'].includes(scenario))
    expect(messages).toBe(scenario === 'create' ? 0 : 1)
    expect(deleted).toEqual(scenario === 'create' ? ['1'] : ['2', '1'])
  } finally {
    await server.stop(true)
  }
}

for (const scenario of ['create', 'missing', 'send', 'cleanup', 'completed'] as const) {
  test('automation load cleans up and checks every run: ' + scenario, () => run(scenario))
}
