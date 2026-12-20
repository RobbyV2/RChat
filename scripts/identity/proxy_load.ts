// Loopback-only qualification of the signed-in forward-auth check on a fresh site.
// Use a release build on an idle host. The timer includes the local HTTP roundtrip.
import assert from 'node:assert/strict'
import { freePort, withSite } from './instance'
import { decision } from './provider'
import { pct, stats } from '../load/lib'

const host = 'wiki.example.com'
const perSecond = 2000
const seconds = 5
const count = perSecond * seconds

async function measure() {
  const port = await freePort()
  const base = 'http://127.0.0.1:' + port
  await withSite(
    async site => {
      const session = await site.register('carol')
      const { id } = await site.api<{ id: string }>('/admin/proxy_applications', 'POST', session, {
        name: 'Wiki',
        hosts: [host],
      })
      const path = '/_rchat/proxy/'
      // Terminate the browser's request locally as the proxy does in the container run.
      const page = async (uri: string, cookie = '') => {
        const response = await fetch(base + uri, { redirect: 'manual', headers: { host, cookie } })
        await response.body?.cancel()
        assert.equal(response.status, 303)
        return response.headers
      }
      const start = await page(path + 'start?application=' + id)
      const destination = await decision(site, session, new URL(start.get('location')!))
      assert.equal(destination.origin, 'https://' + host)
      const callback = await page(
        destination.pathname + destination.search,
        start.getSetCookie()[0].split(';')[0]
      )
      const cookie = callback
        .getSetCookie()
        .find(c => c.startsWith('__Host-rchat_proxy_' + id + '='))
        ?.split(';')[0]
      assert(cookie)
      const address = base + path + 'auth/nginx?application=' + id
      const headers = {
        cookie,
        'X-Original-URL': 'https://' + host + '/home',
        'X-Original-Method': 'GET',
      }
      const check = async () => {
        const then = performance.now()
        const result = await fetch(address, { headers, redirect: 'manual' })
        await result.arrayBuffer()
        assert.equal(result.status, 200)
        assert.equal(result.headers.get('x-rchat-user'), 'carol')
        return performance.now() - then
      }
      for (let i = 0; i < 100; i++) await check()
      // Spread starts evenly and limit outstanding requests so a slow copy cannot build an unbounded queue.
      const times: number[] = []
      let next = 0
      const begin = performance.now()
      const worker = async () => {
        while (next < count) {
          const due = begin + (1000 * next++) / perSecond
          const delay = due - performance.now()
          if (delay > 0) await Bun.sleep(Math.ceil(delay))
          times.push(await check())
        }
      }
      await Promise.all(Array.from({ length: 8 }, worker))
      const rate = (times.length * 1000) / (performance.now() - begin)
      console.log(stats('Forward auth', times, rate.toFixed(1) + ' checks/s'))
      assert.equal(times.length, count)
      // Allow scheduler jitter of up to one percent at the edges of the five-second window.
      assert(rate >= perSecond * 0.99, 'The server fell behind at 2,000 checks per second')
      assert(pct(times, 99) < 2, 'Forward-auth p99 reached 2 ms')
    },
    {
      port,
      env: {
        APP_MODE: 'api-only',
        PUBLIC_URL: base,
        FORWARD_AUTH_HOSTS: host,
        FORWARD_AUTH_CHECK_PEERS: '127.0.0.1',
      },
    }
  )
}

if (import.meta.main) await measure()
