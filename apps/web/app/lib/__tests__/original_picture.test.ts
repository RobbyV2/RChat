import { afterEach, expect, test } from 'bun:test'
import { pictureActions } from '../actions/picture'
import { ctxFor } from '../actions/ctx'
import { ApiError } from '../api'
import { client } from '../client/client'
import { hostedPicture, originalPicture, type PictureSubject } from '../original_picture'
import { setSharing, sharing } from '../platform'
import { member, user } from './fixtures'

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
  acct.api.authedBlob = readBlob
  acct.store.setState(state, true)
  setSharing(platform)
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
