const HEX = /^#[0-9a-f]{6}$/i

// Whether `color` is a six-digit hex color like `#1a2b3c`.
export const validColor = (color: string | null | undefined): color is string =>
  typeof color === 'string' && HEX.test(color)
