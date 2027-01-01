import type { RefObject } from 'react'

export function watchStillFrame(
  img: RefObject<HTMLImageElement | null>,
  canvas: HTMLCanvasElement
) {
  const view = canvas.ownerDocument.defaultView ?? window
  const draw = (box?: DOMRectReadOnly) => {
    const image = img.current
    if (!image?.complete || !image.naturalWidth || !image.naturalHeight) return
    const { naturalWidth: w, naturalHeight: h } = image
    // Keep the source aspect for object-cover. The lightbox zooms a native-size box by transform.
    const density = Math.max(1, view.devicePixelRatio || 1)
    const { width: x, height: y } = box ?? { width: w, height: h }
    const scale = x && y ? Math.min(1, density * Math.max(x / w, y / h)) : 0
    const width = scale && Math.max(1, Math.round(w * scale))
    const height = scale && Math.max(1, Math.round(h * scale))
    if (width === canvas.width && height === canvas.height) return
    canvas.width = width
    canvas.height = height
    if (scale) canvas.getContext('2d')?.drawImage(image, 0, 0, width, height)
  }

  const resize =
    view.ResizeObserver && new view.ResizeObserver(([entry]) => draw(entry.contentRect))
  const pixels =
    view.ResizeObserverEntry && 'devicePixelContentBoxSize' in view.ResizeObserverEntry.prototype
  const load = (event?: Event) => {
    if (!img.current?.complete || (event && event.target !== img.current)) return
    if (canvas.width) canvas.width = 0
    if (!resize) return draw()
    resize.disconnect()
    resize.observe(canvas, { box: pixels ? 'device-pixel-content-box' : 'content-box' })
  }
  // A progressive image can replace a placeholder after the canvas mounts.
  const host = canvas.parentElement
  host?.addEventListener('load', load, true)
  load()
  return () => {
    host?.removeEventListener('load', load, true)
    resize?.disconnect()
    if (canvas.width) canvas.width = 0
  }
}
