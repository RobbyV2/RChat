import type { CanvasLike, Ctx2d } from '../fx/painter'

export type Op = [string, ...unknown[]]

// A device's canvases: `color` glyphs draw colored pixels, `mono` ones draw in the fill color,
// anything else draws nothing.
export const device = (
  color: string[],
  mono: string[] = [],
  opts: { blocked?: boolean; faint?: string[] } = {}
) => {
  const made: (CanvasLike & { ops: Op[] })[] = []
  let reads = 0
  const factory = () => {
    const ops: Op[] = []
    let drawn = ''
    const ctx: Ctx2d = {
      globalAlpha: 1,
      fillStyle: '',
      font: '',
      textAlign: '',
      textBaseline: '',
      setTransform: (...a) => void ops.push(['setTransform', ...a]),
      clearRect: (...a) => void ops.push(['clearRect', ...a]),
      save: () => void ops.push(['save']),
      restore: () => void ops.push(['restore']),
      translate: (...a) => void ops.push(['translate', ...a]),
      rotate: (...a) => void ops.push(['rotate', ...a]),
      scale: (...a) => void ops.push(['scale', ...a]),
      drawImage: (...a) => void ops.push(['drawImage', ctx.globalAlpha, ...a]),
      fillRect: (...a) => void ops.push(['fillRect', ctx.fillStyle, ctx.globalAlpha, ...a]),
      fillText: (text, x, y) => {
        drawn = text
        ops.push(['fillText', text, ctx.font, ctx.fillStyle, x, y])
      },
      getImageData: () => {
        reads += 1
        if (opts.blocked) throw new Error('blocked')
        const data = new Uint8ClampedArray(16)
        if (color.includes(drawn)) data.set([0, 0, 0, 255, 250, 120, 0, 255])
        else if (mono.includes(drawn)) data.set([0, 0, 0, 255, 0, 0, 0, 90])
        else if (opts.faint?.includes(drawn)) data.set([0, 0, 0, 255, 200, 40, 40, 20])
        return { data }
      },
    }
    const canvas: CanvasLike & { ops: Op[] } = {
      width: 300,
      height: 150,
      getContext: () => ctx,
      ops,
    }
    made.push(canvas)
    return canvas
  }
  return { factory, made, reads: () => reads }
}

export const opsOf = (canvas: CanvasLike) => (canvas as CanvasLike & { ops: Op[] }).ops
export const texts = (d: ReturnType<typeof device>) =>
  d.made.flatMap(c => c.ops.filter(op => op[0] === 'fillText').map(op => op[1]))
