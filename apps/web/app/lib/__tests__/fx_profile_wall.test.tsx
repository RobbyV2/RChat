import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ProfileWall } from '../../components/fx/profile_wall'

test('a card outside a bound effects tab has no wall', () => {
  expect(renderToStaticMarkup(<ProfileWall createdAt={1_700_000_000} friend />)).toBe('')
})
