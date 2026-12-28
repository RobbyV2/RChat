import { afterEach, describe, expect, test } from 'bun:test'
import { notifications, setNotifier, setSharing, sharing } from '../platform'
import { asPng, webSharing } from '../platform/web_sharing'
import { desktopSharing } from '../platform/desktop_sharing'
import { mobileSharing } from '../platform/mobile'
import { allowNotifications, permissionOf } from '../platform/notifications'
import { webNotifier } from '../platform/web_notifications'
import { fakeNotifier } from './fake_notifier'

const g = globalThis as Record<string, unknown>
const saved = [
  'Notification',
  'window',
  'document',
  'navigator',
  'ClipboardItem',
  'createImageBitmap',
].map(k => [k, g[k]] as const)

afterEach(() => {
  for (const [k, v] of saved) g[k] = v
  setNotifier(webNotifier)
})

class FakeNotification {
  static permission: NotificationPermission = 'granted'
  static made: FakeNotification[] = []
  static requestPermission = async () => FakeNotification.permission
  onclick: (() => void) | null = null
  closed = false
  constructor(
    public title: string,
    public opts: NotificationOptions & { renotify?: boolean }
  ) {
    FakeNotification.made.push(this)
  }
  close() {
    this.closed = true
  }
}

const events = () => {
  const on = new Map<string, () => void>()
  return {
    on,
    addEventListener: (k: string, f: () => void) => void on.set(k, f),
    removeEventListener: (k: string) => void on.delete(k),
  }
}

describe('registry', () => {
  test('the web adapter by default; a registered one replaces it', () => {
    expect(notifications()).toBe(webNotifier)
    const fake = fakeNotifier('granted')
    setNotifier(fake)
    expect(notifications()).toBe(fake)
    notifications().show({ title: 't', body: 'b', tag: 'c1', onClick: () => {} })
    expect(fake.shown.map(n => n.tag)).toEqual(['c1'])
  })

  test('permission values are normalized', () => {
    expect(permissionOf('granted')).toBe('granted')
    expect(permissionOf('denied')).toBe('denied')
    expect(permissionOf('prompt')).toBe('default')
    expect(permissionOf(undefined)).toBe('default')
  })

  test('an opt-in prompts only while undecided and gives platform-specific recovery', async () => {
    const system = fakeNotifier('denied')
    let requests = 0
    system.requestPermission = async () => {
      requests++
      system.grant('granted')
      return 'granted'
    }
    await expect(allowNotifications(system, true)).rejects.toThrow('device settings')
    await expect(allowNotifications(system, false)).rejects.toThrow('site settings')
    system.grant('unsupported')
    await expect(allowNotifications(system, false)).rejects.toThrow('secure connection')
    expect(requests).toBe(0)
    system.grant('default')
    await allowNotifications(system, false)
    await allowNotifications(system, false)
    expect(requests).toBe(1)
  })
})

describe('web adapter', () => {
  test('unsupported without the Notification API', async () => {
    delete g.Notification
    expect(webNotifier.supported()).toBe(false)
    expect(webNotifier.permission()).toBe('unsupported')
    expect(await webNotifier.requestPermission()).toBe('unsupported')
    expect(webNotifier.show({ title: 't', body: '', tag: 'x', onClick: () => {} })).toBeNull()
  })

  test('shows with tag and renotify; click focuses, closes and calls back', () => {
    g.Notification = FakeNotification
    FakeNotification.permission = 'granted'
    FakeNotification.made = []
    let focused = 0
    let clicked = 0
    g.window = { focus: () => void (focused += 1) }
    const handle = webNotifier.show({
      title: 'Alice',
      body: 'hi',
      tag: 'c1',
      renotify: true,
      onClick: () => void (clicked += 1),
    })
    const [n] = FakeNotification.made
    expect(n.title).toBe('Alice')
    expect(n.opts.tag).toBe('c1')
    expect(n.opts.renotify).toBe(true)
    n.onclick?.()
    expect([focused, clicked, n.closed]).toEqual([1, 1, true])
    handle?.close()
  })

  test('nothing is shown without permission', () => {
    g.Notification = FakeNotification
    FakeNotification.permission = 'denied'
    FakeNotification.made = []
    expect(webNotifier.permission()).toBe('denied')
    expect(webNotifier.show({ title: 't', body: '', tag: 'x', onClick: () => {} })).toBeNull()
    expect(FakeNotification.made).toEqual([])
  })

  test('closing or signing out retires even a queued click on a browser alert', () => {
    g.Notification = FakeNotification
    FakeNotification.permission = 'granted'
    FakeNotification.made = []
    let clicks = 0
    g.window = { focus: () => {} }
    const session = new AbortController()
    const show = () =>
      webNotifier.show({
        title: 'RChat',
        body: '',
        tag: 'd1',
        signal: session.signal,
        onClick: () => void clicks++,
      })
    const first = show()
    const queued = FakeNotification.made[0].onclick
    first?.close()
    queued?.()
    show()
    const stale = FakeNotification.made[1].onclick
    session.abort()
    stale?.()
    expect(show()).toBeNull()
    expect(FakeNotification.made.map(n => n.closed)).toEqual([true, true])
    expect(clicks).toBe(0)
  })

  test('a revoked permission is reported through the Permissions API', async () => {
    g.Notification = FakeNotification
    FakeNotification.permission = 'granted'
    const status = events()
    g.navigator = { permissions: { query: async () => status } }
    g.window = events()
    g.document = events()
    const seen: string[] = []
    const stop = webNotifier.onPermissionChange(p => void seen.push(p))
    await Promise.resolve()
    await Promise.resolve()
    FakeNotification.permission = 'denied'
    status.on.get('change')?.()
    status.on.get('change')?.()
    expect(seen).toEqual(['denied'])
    stop()
    expect(status.on.size).toBe(0)
  })

  test('badge on the app icon; the title is set whole', () => {
    const calls: string[] = []
    g.document = { title: 'RChat' }
    g.navigator = {
      setAppBadge: async (n: number) => void calls.push(`set ${n}`),
      clearAppBadge: async () => void calls.push('clear'),
    }
    webNotifier.setBadge(3)
    expect((g.document as { title: string }).title).toBe('RChat')
    webNotifier.setBadge(0)
    expect(calls).toEqual(['set 3', 'clear'])
    webNotifier.setTitle('(3) • #general · Club')
    expect((g.document as { title: string }).title).toBe('(3) • #general · Club')
  })

  test('the favicon mark goes on each icon link and comes off again', async () => {
    const link = { href: 'http://x/favicon.ico', dataset: {} as Record<string, string> }
    g.document = { title: 'RChat', querySelectorAll: () => [link] }
    webNotifier.setMark('none')
    expect([link.href, link.dataset.baseHref]).toEqual([
      'http://x/favicon.ico',
      'http://x/favicon.ico',
    ])
    link.href = 'data:image/png;base64,AAAA'
    webNotifier.setMark('none')
    expect(link.href).toBe('http://x/favicon.ico')
  })
})

describe('sharing', () => {
  const nav = (over: Record<string, unknown>) =>
    Object.defineProperty(globalThis, 'navigator', { value: over, configurable: true })

  test('registry defaults to the web adapter and accepts another', () => {
    expect(sharing()).toBe(webSharing)
    const fake = { ...webSharing, canShare: () => true }
    setSharing(fake)
    expect(sharing()).toBe(fake)
    setSharing(webSharing)
  })

  test('web clipboard and share report what happened', async () => {
    const copied: string[] = []
    nav({ clipboard: { writeText: async (t: string) => void copied.push(t) } })
    expect(await webSharing.copyText('rc1.abc')).toBe(true)
    expect(copied).toEqual(['rc1.abc'])
    nav({})
    expect(await webSharing.copyText('x')).toBe(false)
    expect(webSharing.canShare()).toBe(false)
    expect(await webSharing.share({ url: 'http://x/config/a/' })).toBe('failed')
    nav({ clipboard: { writeText: async () => Promise.reject(new Error('denied')) } })
    expect(await webSharing.copyText('x')).toBe(false)
    const shared: unknown[] = []
    nav({ share: async (d: unknown) => void shared.push(d) })
    expect(webSharing.canShare()).toBe(true)
    expect(await webSharing.share({ url: 'http://x/config/a/' })).toBe('shared')
    expect(shared).toEqual([{ url: 'http://x/config/a/' }])
    nav({
      share: async () => Promise.reject(new DOMException('no', 'AbortError')),
    })
    expect(await webSharing.share({ url: 'u' })).toBe('cancelled')
  })

  // A browser whose images decode into `w` by `h` bitmaps drawn into canvases that make PNGs.
  const drawing = (w: number, h: number) => {
    const drawn: unknown[] = []
    g.createImageBitmap = async (source: unknown) => ({
      width: w,
      height: h,
      source,
      close: () => {},
    })
    g.document = {
      createElement: () => {
        const canvas = {
          width: 0,
          height: 0,
          getContext: () => ({ drawImage: (bitmap: unknown) => void drawn.push(bitmap) }),
          toBlob: (done: (b: Blob | null) => void, type: string) =>
            done(new Blob([`${canvas.width}x${canvas.height}`], { type })),
        }
        return canvas
      },
    }
    return drawn
  }

  test('an image becomes PNG at its own size; PNG bytes go as they are', async () => {
    const drawn = drawing(4, 3)
    const png = new Blob(['p'], { type: 'image/png' })
    expect(await asPng(png)).toBe(png)
    const out = await asPng(new Blob(['j'], { type: 'image/jpeg' }))
    expect([out.type, await out.text(), drawn.length]).toEqual(['image/png', '4x3', 1])
  })

  test('the web adapter copies an image as PNG where the clipboard takes images', async () => {
    drawing(2, 2)
    const written: Record<string, Promise<Blob>>[] = []
    class Item {
      constructor(public items: Record<string, Promise<Blob>>) {
        written.push(items)
      }
    }
    // Like a browser, the clipboard waits for the bytes of what it writes.
    nav({
      clipboard: {
        write: async (items: Item[]) => {
          for (const item of items) for (const bytes of Object.values(item.items)) await bytes
        },
      },
    })
    expect(webSharing.canCopyImage()).toBe(false)
    expect(await webSharing.copyImage(new Blob(['j'], { type: 'image/jpeg' }))).toBe(false)
    g.ClipboardItem = Item
    expect(webSharing.canCopyImage()).toBe(true)
    expect(await webSharing.copyImage(new Blob(['j'], { type: 'image/jpeg' }))).toBe(true)
    expect(Object.keys(written[0])).toEqual(['image/png'])
    expect((await written[0]['image/png']).type).toBe('image/png')
    const fetched = Promise.resolve(new Blob(['w'], { type: 'image/webp' }))
    expect(await webSharing.copyImage(fetched)).toBe(true)
    expect((await written[1]['image/png']).type).toBe('image/png')
    expect(await webSharing.copyImage(Promise.reject(new Error('offline')))).toBe(false)
    nav({ clipboard: { write: async () => Promise.reject(new Error('denied')) } })
    expect(await webSharing.copyImage(new Blob(['j'], { type: 'image/jpeg' }))).toBe(false)
    nav({})
    expect(webSharing.canCopyImage()).toBe(false)
  })

  test("the web opens an image on its own; a home screen iPhone app and the shells not the page's blobs", () => {
    const opened: unknown[][] = []
    g.window = { open: (...a: unknown[]) => void opened.push(a) }
    expect(webSharing.canOpenOriginal('blob:https://x/1')).toBe(true)
    nav({ standalone: true })
    expect(webSharing.canOpenOriginal('blob:https://x/1')).toBe(false)
    expect(webSharing.canOpenOriginal('https://x/api/media/f1')).toBe(true)
    nav({ standalone: false })
    expect(webSharing.canOpenOriginal('blob:https://x/1')).toBe(true)
    webSharing.openOriginal('blob:https://x/1')
    expect(opened).toEqual([['blob:https://x/1', '_blank', 'noopener,noreferrer']])
    const call = async () => null as never
    for (const shell of [mobileSharing(call, () => {}), desktopSharing(call, () => {})]) {
      expect(shell.canOpenOriginal('blob:https://x/1')).toBe(false)
      expect(shell.canOpenOriginal('https://chat.example/api/media/f1')).toBe(true)
    }
  })

  test('the web adapter prints where the window can; the shells do not', async () => {
    g.window = { print: () => {} }
    expect(webSharing.canPrint()).toBe(true)
    g.window = undefined
    expect(webSharing.canPrint()).toBe(false)
    g.document = undefined
    expect(await webSharing.print('<p>x</p>')).toBe(false)
    const call = async () => null as never
    for (const shell of [mobileSharing(call, () => {}), desktopSharing(call, () => {})]) {
      expect(shell.canPrint()).toBe(false)
      expect(await shell.print('<p>x</p>')).toBe(false)
    }
  })
})
