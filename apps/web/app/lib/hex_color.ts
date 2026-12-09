const HEX = /^#[0-9a-f]{6}$/i

// Whether `color` is a six-digit hex color like `#1a2b3c`.
export const validColor = (color: string | null | undefined): color is string =>
  typeof color === 'string' && HEX.test(color)

// A color kept as a number (0xRRGGBB) as its `#rrggbb` text; null for anything else.
export const colorHex = (c: number | null | undefined): string | null =>
  typeof c === 'number' && Number.isInteger(c) && c >= 0 && c <= 0xffffff
    ? `#${c.toString(16).padStart(6, '0')}`
    : null

// A `#rrggbb` color as the number it is kept as; null for anything else.
export const colorInt = (hex: string | null | undefined): number | null =>
  validColor(hex) ? parseInt(hex.slice(1), 16) : null
