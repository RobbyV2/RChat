import { expect, test } from 'bun:test'
import { bindDraftLinks, draftLinkTarget, insertCopiedPlace } from '../insert_place'
import type { ForwardClip } from '../forward'
import { testAccount } from './test_account'

function input(value = '') {
  const el = Object.assign(new EventTarget(), {
    value,
    selectionStart: 0,
    selectionEnd: 0,
    isConnected: true,
    readOnly: false,
    disabled: false,
    ownerDocument: { activeElement: null },
    getClientRects: () => [{}],
    focus() {
      el.dispatchEvent(new Event('focus'))
    },
    setSelectionRange(start: number, end: number) {
      el.selectionStart = start
      el.selectionEnd = end
    },
  })
  return { el, field: el as unknown as HTMLTextAreaElement }
}

test('the palette edits the last focused writable draft of its own account', () => {
  const account = testAccount('ann'),
    other = testAccount('bob')
  const main = input(),
    thread = input('before abc after')
  const values: string[] = []
  let current = true
  const unbind = bindDraftLinks(
    account,
    main.field,
    null,
    text => values.push(text),
    () => true
  )
  const unthread = bindDraftLinks(
    account,
    thread.field,
    null,
    text => values.push(text),
    () => current
  )
  expect(draftLinkTarget(other)).toBeNull()
  thread.el.setSelectionRange(7, 10)
  thread.el.focus()
  const captured = draftLinkTarget(account)!
  expect(captured.insert('https://site.test/dm/4/')).toBe(true)
  expect(values).toEqual(['before https://site.test/dm/4/ after'])
  expect(thread.el.selectionStart).toBe(thread.el.value.indexOf(' after'))
  expect(main.el.value).toBe('')
  current = false
  expect(captured.insert('unavailable')).toBe(false)
  expect(draftLinkTarget(account)).not.toBe(captured)
  main.el.readOnly = true
  expect(draftLinkTarget(account)).toBeNull()
  unthread()
  unbind()
})

test('a link lookup started for an earlier copy cannot modify the draft or the replacement clip', async () => {
  const account = testAccount('ann')
  const original: ForwardClip = {
    id: 8,
    author: null,
    snippet: '',
    body: '',
    has_media: false,
    created_at: 0,
  }
  const newer = { kind: 'link' as const, path: '/dm/3/' }
  const path = Promise.withResolvers<string | null>()
  account.store.setState({ forwardClip: original, forwardLinkPath: () => path.promise })
  const writes: string[] = []
  const insert = (href: string) => {
    writes.push(href)
    return true
  }
  const pending = insertCopiedPlace(account, original, insert)
  account.store.setState({ forwardClip: newer })
  path.resolve('/dm/2/8/')
  await pending
  expect(writes).toEqual([])
  await insertCopiedPlace(account, newer, insert)
  expect(writes).toEqual([account.shareOrigin + '/dm/3/'])
  expect(account.store.getState().forwardClip).toBe(newer)
})
