import { afterEach, expect, test } from 'bun:test'
import { pictureActions } from '../actions/picture'
import { ctxFor } from '../actions/ctx'
import { ApiError } from '../api'
import { client } from '../client/client'
import { avatarSvg } from '../generated_picture'
import { identiconSvg } from '../identicon'
import { shelfOf } from '../media_lightbox'
import { hostedPicture, originalPicture, type PictureSubject } from '../original_picture'
import { setSharing, sharing } from '../platform'
import { me, member, user } from './fixtures'

const acct = client.shown()
const platform = sharing()
const state = acct.store.getState()
const readBlob = acct.api.authedBlob
const person = user('alex', { avatar_image: 'account-a' })
const subject: PictureSubject = { kind: 'user', server: null, user: person }
const gif = new Blob(['GIF89a'], { type: 'image/gif' })
const show = () =>
  acct.store.setState({
    streamer: false,
    avatarMode: 'pictures',
    settings: { ...state.settings, profile_pictures: true, animated_profile_pictures: true },
  })

afterEach(() => {
  shelfOf(acct).close()
  acct.api.authedBlob = readBlob
  acct.store.setState(state, true)
  setSharing(platform)
})

test('the viewer opens the largest allowed file and saves its original bytes until access ends', async () => {
  show()
  const paths: string[] = []
  const saved: [string, Blob][] = []
  acct.api.authedBlob = async url => {
    paths.push(url.substring(url.indexOf('/avatars/')))
    return gif
  }
  setSharing({
    ...platform,
    saveBlob: (name, bytes) => {
      saved.push([name, bytes])
      return true
    },
  })
  const lifetime = new AbortController()
  const trigger = {} as Element
  const ctx = ctxFor(
    acct.store.getState(),
    { kind: 'picture', subject, lifetime: lifetime.signal },
    'button',
    acct,
    null
  )
  const view = pictureActions.find(a => a.id === 'picture_view')!
  await view.run({ ...ctx, element: trigger }, {})
  const shelf = shelfOf(acct)
  const open = shelf.state()!
  expect(open.back).toBe(trigger)
  const entry = shelf.entry(open.from)!
  expect(entry.item).toMatchObject({ picture: true, name: 'profile-picture.gif', size: gif.size })
  const save = entry.act()!.menu.download!
  save()
  expect(saved).toEqual([['profile-picture.gif', gif]])
  expect(paths).toEqual(['/avatars/account-a/512/animated'])
  lifetime.abort()
  expect(shelf.state()).toBeNull()
  expect(shelf.entry(open.from)).toBeUndefined()
  expect(view.available(ctx)).toBe(false)
  save()
  expect(saved).toHaveLength(1)
})

test('a late thumbnail request cannot reopen the viewer after a newer selection was closed', async () => {
  show()
  const first = Promise.withResolvers<Blob>()
  const current = new Blob(['newer'], { type: 'image/png' })
  acct.api.authedBlob = url =>
    url.includes('account-a') ? first.promise : Promise.resolve(current)
  const click = (target: PictureSubject) => {
    const ctx = ctxFor(
      acct.store.getState(),
      { kind: 'picture', subject: target },
      'button',
      acct,
      null
    )
    return pictureActions
      .find(a => a.id === 'picture_view')!
      .run({ ...ctx, element: {} as Element }, {})
  }
  const earlier = click(subject)
  await click({ kind: 'user', server: null, user: user('sam', { avatar_image: 'newer' }) })
  const shelf = shelfOf(acct)
  expect(shelf.entry(shelf.state()!.from)?.item.name).toBe('profile-picture.png')
  shelf.close()
  first.resolve(gif)
  await earlier
  expect(shelf.state()).toBeNull()
})

test('generated media follows the server avatar and device mode without reading a hidden upload', () => {
  show()
  const profile = {
    name: null,
    avatar_kind: 'color' as const,
    avatar_color: '#aa3344',
    avatar_image: null,
  }
  acct.store.setState({
    settings: { ...acct.store.getState().settings, server_profiles: true },
    memberInfo: { club: { alex: member('alex', { ...person, profile }) } },
  })
  const local: PictureSubject = { ...subject, server: 'club' }
  const generated = originalPicture(acct, null, local, true)!
  expect(generated.animated).toBe(false)
  expect(generated.key).toContain('#aa3344')
  expect(generated.key).not.toContain('account-a')
  const banner: PictureSubject = { kind: 'banner', seed: 'alex', background: '#aa3344' }
  acct.store.setState({ avatarMode: 'identicon' })
  expect(originalPicture(acct, null, subject, true)?.key).not.toContain('account-a')
  expect(originalPicture(acct, null, banner, true)).not.toBeNull()
  acct.store.setState({ streamer: true })
  expect(originalPicture(acct, null, subject, true)).toBeNull()
  expect(originalPicture(acct, null, banner, true)).toBeNull()
  acct.store.setState({ streamer: false, blocked: { alex: true } })
  expect(originalPicture(acct, null, subject, true)).toBeNull()
  expect(originalPicture(acct, null, banner, true)).toBeNull()
})

test('exported built-ins keep the same mark and color without embedding names or arbitrary markup', () => {
  const custom = user('alex', { avatar_kind: 'identicon', avatar_color: '#223344' })
  const svg = avatarSvg(custom, 'builtin', 'dark', false)
  expect(svg).toContain('width="1024" height="1024"')
  expect(svg).toContain('fill="#223344"')
  expect(svg).toContain(identiconSvg('alex', '#223344'))
  expect(svg).not.toContain('alex')
  expect(avatarSvg(custom, 'color', 'dark', false)).toContain('stroke-linecap="round"')
  expect(avatarSvg(custom, 'color', 'dark', true)).toContain(identiconSvg('alex', null))
  const unsafe = user('bad<text>', { avatar_color: '"><script/>' })
  expect(avatarSvg(unsafe, 'builtin', 'dark', false)).not.toMatch(/<text|<script/)
})

test('a missing 512 px hosted animation falls back to the 128 px animation', async () => {
  const paths: string[] = []
  acct.api.authedBlob = async url => {
    paths.push(url.substring(url.indexOf('/avatars/')))
    if (paths.length === 1) throw new ApiError('missing size', 404)
    return gif
  }
  expect(await hostedPicture(acct, 'a-a', true).read()).toBe(gif)
  expect(paths).toEqual(['/avatars/a-a/512/animated', '/avatars/a-a/128/animated'])
})

test('a hosted refusal or a non-image is returned as a failure', async () => {
  let reads = 0
  acct.api.authedBlob = async () => {
    reads++
    throw new ApiError('refused', 403)
  }
  const failure = (p: Promise<Blob>) =>
    p.then(
      () => null,
      (error: Error) => error.message
    )
  expect(await failure(hostedPicture(acct, 'a-a', true).read())).toBe('refused')
  expect(reads).toBe(1)
  acct.api.authedBlob = async () => new Blob(['file'], { type: 'text/html' })
  expect(await failure(hostedPicture(acct, 'a', false).read())).toBe('This picture is unavailable')
})

test('the menu reads the current member picture and display choices before fetching', () => {
  show()
  acct.store.setState({ memberInfo: { club: { alex: member('alex', { avatar_image: 'fresh' }) } } })
  expect(originalPicture(acct, null, { ...subject, server: 'club' })?.key).toBe('fresh/false')
  expect(originalPicture(acct, null, subject)?.animated).toBe(true)
  acct.store.setState({
    settings: { ...acct.store.getState().settings, animated_profile_pictures: false },
  })
  expect(originalPicture(acct, null, subject)?.animated).toBe(false)
  acct.store.setState({ avatarMode: 'builtin' })
  expect(originalPicture(acct, null, subject)).toBeNull()
})

test('a public profile can only open the picture that the link supplied', () => {
  show()
  acct.store.setState({ me: me('alex', { avatar_image: 'private' }) })
  const linked: PictureSubject = { ...subject, linked: true }
  expect(originalPicture(acct, null, subject)?.key).toBe('private/false')
  expect(originalPicture(acct, null, linked)?.key).toBe('account-a/true')
  expect(originalPicture(acct, null, { ...linked, user: user('alex') })).toBeNull()
})

test('turning on streamer mode while the original loads prevents the download', async () => {
  show()
  let resolve!: (blob: Blob) => void
  const bytes = new Promise<Blob>(done => {
    resolve = done
  })
  let reads = 0
  acct.api.authedBlob = () => {
    reads++
    return bytes
  }
  const saved: string[] = []
  setSharing({
    ...platform,
    saveBlob: name => {
      saved.push(name)
      return true
    },
  })
  const ctx = ctxFor(acct.store.getState(), { kind: 'picture', subject }, 'menu', acct, null)
  const save = pictureActions.find(a => a.id === 'picture_save')!
  expect(save.available(ctx)).toBe(true)
  const pending = save.run(ctx, {})
  expect(reads).toBe(1)
  acct.store.setState({ streamer: true })
  resolve(gif)
  await pending
  expect(save.available(ctx)).toBe(false)
  expect(saved).toEqual([])
})
