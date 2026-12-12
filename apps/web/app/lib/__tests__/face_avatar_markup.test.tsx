import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { FaceAvatar } from '../../components/face_avatar'
import { KeyAvatar } from '../../components/p2p/key_avatar'
import { UserAvatar } from '../../components/user_avatar'
import { shownUser } from '../people'
import { user } from './fixtures'

test('a P2P place draws the key picture and a hosted one the account picture', () => {
  const person = shownUser(user('bob'), null)
  expect(renderToStaticMarkup(<FaceAvatar peer person={person} size={20} />)).toBe(
    renderToStaticMarkup(<KeyAvatar person={person} size={20} />)
  )
  expect(renderToStaticMarkup(<FaceAvatar peer={false} person={person} size={20} />)).toBe(
    renderToStaticMarkup(<UserAvatar person={person} size={20} />)
  )
})
