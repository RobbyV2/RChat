import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { RoleChip } from '../../components/role_chip'
import { unnamed } from '../names'

test('a role chip shows its color and name, and a remove button only where one is given', () => {
  const plain = renderToStaticMarkup(<RoleChip name="Mods" color="#336699" own />)
  expect(plain).toContain('Mods')
  expect(plain).toContain('#336699')
  expect(plain.includes('<button')).toBe(false)
  const taken = renderToStaticMarkup(
    <RoleChip
      as="li"
      data={{ 'data-p2p-role-chip': 'Mods' }}
      name="Mods"
      color={null}
      own
      remove={{ label: unnamed('Remove Mods'), run: () => {} }}
    />
  )
  expect(taken).toContain('<li')
  expect(taken).toContain('data-p2p-role-chip="Mods"')
  expect(taken).toContain('aria-label="Remove Mods"')
  expect(taken).toContain('var(--color-outline)')
})
