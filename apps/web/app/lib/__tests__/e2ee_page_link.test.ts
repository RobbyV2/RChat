import { expect, test } from 'bun:test'
import { hostNet, pageLink } from '../e2ee/device_host'

test("the worker's requests go to the page and its answers come back by id", async () => {
  const posted: unknown[] = []
  const link = pageLink(m => posted.push(m))
  const one = link.ask('directory', ['bob'])
  const two = link.ask('revoke', ['d1', { reason: 'lost' }])
  expect(posted).toEqual([
    { e2ee: { ask: { id: 1, route: 'directory', args: ['bob'] } } },
    { e2ee: { ask: { id: 2, route: 'revoke', args: ['d1', { reason: 'lost' }] } } },
  ])
  expect(link.told({ id: 1 })).toBe(false)
  expect(link.told({ told: { id: 2, ok: false, error: 'Wrong password', status: 403 } })).toBe(true)
  expect(link.told({ told: { id: 1, ok: true, value: { devices: [] } } })).toBe(true)
  expect(link.told({ told: { id: 1, ok: true, value: 'again' } })).toBe(true)
  expect(await one).toEqual({ devices: [] })
  const refused = await two.catch((e: unknown) => e)
  expect(refused instanceof Error && refused.message).toBe('Wrong password')
  expect((refused as { status?: number }).status).toBe(403)
  link.emit({ kind: 'gap', gid: 'ab' })
  expect(posted.at(-1)).toEqual({ e2ee: { event: { kind: 'gap', gid: 'ab' } } })
})

test('the module reaches the page with JSON text, bytes tagged', async () => {
  const seen: unknown[] = []
  const net = hostNet({
    ask: async (route, args) => {
      seen.push([route, args])
      return route === 'tree' ? new Uint8Array([1, 2, 3]) : undefined
    },
    emit: ev => seen.push(ev),
  })
  expect(await net.call('tree', '["ab",{"$bytes":"AQ"}]')).toBe('{"$bytes":"AQID"}')
  expect(await net.call('leave', '["ab"]')).toBe('null')
  net.emit('{"kind":"progress","progress":null}')
  expect(seen).toEqual([
    ['tree', ['ab', new Uint8Array([1])]],
    ['leave', ['ab']],
    { kind: 'progress', progress: null },
  ])
})
