import { expect, test } from 'bun:test'
import { colorHex, colorInt } from '../hex_color'
import { fromHex, hex } from '../p2p/roles'
import { hexColor } from '../rich_embeds'
import { embedColor } from '../webhooks'

test('a color number and its #rrggbb text convert both ways', () => {
  expect(colorHex(0x336699)).toBe('#336699')
  expect(colorHex(0)).toBe('#000000')
  for (const bad of [null, undefined, -1, 0x1000000, 1.5]) expect(colorHex(bad)).toBeNull()
  expect(colorInt('#336699')).toBe(0x336699)
  expect(colorInt('#33669')).toBeNull()
  expect(colorInt(null)).toBeNull()
})

test('the role, webhook and embed helpers share the conversion', () => {
  expect(hex(0x0a0b0c)).toBe('#0a0b0c')
  expect(hex(null)).toBeUndefined()
  expect(fromHex('#0A0B0C')).toBe(0x0a0b0c)
  expect(embedColor(0xff0000)).toBe('#ff0000')
  expect(hexColor('#00ff00')).toBe(0x00ff00)
  expect(hexColor('green')).toBeUndefined()
})
