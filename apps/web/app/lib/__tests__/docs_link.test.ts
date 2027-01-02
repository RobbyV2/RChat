import { describe, expect, test } from 'bun:test'
import { DOCS_PATH, docsPlace, publicDocs } from '../docs_link'

describe('where the docs open', () => {
  test('visitors get a link only when the current site serves its docs', async () => {
    const { signal } = new AbortController()
    const check = (status: number, type = 'text/html; charset=utf-8') =>
      publicDocs(
        signal,
        async () => new Response(null, { status, headers: { 'Content-Type': type } })
      )
    expect(await check(200)).toBe('/docs/')
    expect(await check(404)).toBeNull()
    expect(await check(200, 'application/json')).toBeNull()
    expect(
      await publicDocs(signal, async () => {
        throw new TypeError('offline')
      })
    ).toBeNull()
  })

  test('the docs check sends no account credentials or sign-in address', async () => {
    let sent: RequestInit | undefined
    let path = ''
    await publicDocs(new AbortController().signal, async (url, init) => {
      path = url
      sent = init
      return new Response(null)
    })
    expect(path).toBe('/docs/')
    expect(sent).toMatchObject({
      method: 'HEAD',
      mode: 'same-origin',
      credentials: 'omit',
      headers: {},
      referrerPolicy: 'no-referrer',
      redirect: 'error',
      cache: 'no-store',
    })
  })

  test('a copy the app carries always opens', () => {
    for (const served of [true, false, undefined])
      expect(docsPlace({ bundled: true, served, instance: 'Example' })).toEqual({
        kind: 'open',
        url: DOCS_PATH,
      })
  })

  test("the serving instance's switch decides for the web app it serves", () => {
    expect(docsPlace({ bundled: false, served: true, instance: 'Example' }).kind).toBe('open')
    expect(docsPlace({ bundled: false, served: undefined, instance: 'Example' }).kind).toBe('open')
    expect(docsPlace({ bundled: false, served: false, instance: 'Example' })).toEqual({
      kind: 'off',
      reason: 'Documentation is turned off on Example.',
    })
  })
})
