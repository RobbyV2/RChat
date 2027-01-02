import type { Page } from 'playwright-core'
import type { AuditNode } from '../apps/web/app/lib/layout_audit'
import type { LayoutNode } from '../apps/web/app/lib/layout_check'

// The lively spring can outlast a panel's content loading. Only wait for
// finite panel transitions, so looping indicators cannot block a measurement.
export const settlePanels = (page: Page) =>
  page.waitForFunction(
    () => {
      const panels = document.querySelectorAll(
        '[data-sheet], [data-drawer-panel], [data-drawer] [data-backdrop]'
      )
      for (const panel of panels) {
        for (const animation of panel.getAnimations()) {
          if (
            animation.playState === 'running' &&
            Number.isFinite(animation.effect?.getComputedTiming().endTime)
          )
            return false
        }
      }
      return true
    },
    undefined,
    { timeout: 5000 }
  )

// Every visible element, measured for both checkers.
export const measure = (page: Page) =>
  page.evaluate(() => {
    const probe = document.createElement('div')
    probe.style.cssText =
      'position:fixed;visibility:hidden;padding:env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left)'
    document.body.appendChild(probe)
    const ps = getComputedStyle(probe)
    const safe = {
      top: parseFloat(ps.paddingTop) || 0,
      right: parseFloat(ps.paddingRight) || 0,
      bottom: parseFloat(ps.paddingBottom) || 0,
      left: parseFloat(ps.paddingLeft) || 0,
    }
    probe.remove()
    const ids = new Map<Element, number>()
    const layout: LayoutNode[] = []
    const audit: AuditNode[] = []
    const coarse = matchMedia('(pointer: coarse)').matches
    // Let the browser convert CSS colors (including color-mix) to sRGB and composite them
    // over the surfaces behind the control. Never read or draw a field's value.
    const canvas = document.createElement('canvas')
    canvas.width = canvas.height = 1
    const pixel = canvas.getContext('2d', { willReadFrequently: true })!
    const paint = (color: string) => {
      pixel.fillStyle = color
      pixel.fillRect(0, 0, 1, 1)
    }
    const readPixel = (): [number, number, number] => {
      const [r, g, b] = pixel.getImageData(0, 0, 1, 1).data
      return [r, g, b]
    }
    const inkOnPaper = (style: CSSStyleDeclaration) => {
      const fill = style.getPropertyValue('-webkit-text-fill-color')
      pixel.globalAlpha = style.opacity ? Number(style.opacity) : 1
      paint(fill && fill !== 'currentcolor' ? fill : style.color)
      pixel.globalAlpha = 1
      return readPixel()
    }
    const fieldColors = (el: Element, style: CSSStyleDeclaration) => {
      pixel.clearRect(0, 0, 1, 1)
      paint(style.backgroundColor)
      const opaque = pixel.getImageData(0, 0, 1, 1).data[3] === 255
      if (!opaque) {
        pixel.globalCompositeOperation = 'destination-over'
        for (let p = el.parentElement; p; p = p.parentElement)
          paint(getComputedStyle(p).backgroundColor)
        pixel.globalCompositeOperation = 'source-over'
      }
      const paper = readPixel()
      const pixels = pixel.getImageData(0, 0, 1, 1)
      const ink = inkOnPaper(style)
      let placeholder
      if (el.matches('input[placeholder], textarea[placeholder]')) {
        pixel.putImageData(pixels, 0, 0)
        // The composer paints the hint in a separate line so it can ellipsize.
        // If an empty editor loses that line, check the native placeholder instead.
        const hint = el.parentElement?.querySelector(':scope > [data-composer-hint]')
        const visible = hint?.checkVisibility({ opacityProperty: true, visibilityProperty: true })
        placeholder = inkOnPaper(
          hint && (visible || !el.matches(':placeholder-shown'))
            ? getComputedStyle(hint)
            : getComputedStyle(el, '::placeholder')
        )
      }
      return { ink, paper, placeholder, opaque }
    }
    const ownText = (el: Element) =>
      !el.matches('textarea, select, option, optgroup') &&
      [...el.childNodes].some(n => n.nodeType === 3 && !!n.textContent?.trim())
    // Labels leave the browser and may end up in logs. Use the DOM position and
    // structural markers, never titles, field contents or an ancestor's innerText.
    const describe = (el: Element) => {
      const tag = el.tagName.toLowerCase()
      const role = el.getAttribute('role')
      const mark = el.getAttributeNames().find(name => name.startsWith('data-'))
      return `${tag}${role ? `[${role}]` : ''}${mark ? `[${mark}]` : ''} #${ids.get(el) ?? layout.length}`
    }
    const visible = (el: Element) =>
      el.checkVisibility({ opacityProperty: true, visibilityProperty: true })
    // What only a screen reader gets (clipped to one pixel), with everything in it.
    const unseen = new WeakSet<Element>()
    for (const el of document.querySelectorAll('body *')) {
      if (el.closest('[data-motion-exit]')) continue
      if (el instanceof SVGElement && !(el instanceof SVGSVGElement)) continue
      const cs = getComputedStyle(el)
      if (cs.display === 'contents' || !visible(el)) continue
      const r = el.getBoundingClientRect()
      if (r.width === 0 || r.height === 0) continue
      if (
        (el.parentElement && unseen.has(el.parentElement)) ||
        (cs.position === 'absolute' && r.width <= 1 && r.height <= 1 && cs.overflowX !== 'visible')
      ) {
        unseen.add(el)
        continue
      }
      // Fixed boxes escape the overflow of ancestors between them and their containing block.
      // The browser reports that block as the offset parent, or null for the viewport.
      let p: Element | null =
        cs.position === 'fixed' && el instanceof HTMLElement ? el.offsetParent : el.parentElement
      while (p && !ids.has(p)) p = p.parentElement
      ids.set(el, layout.length)
      const neg = (v: string) => Math.max(0, -parseFloat(v) || 0)
      const label = describe(el)
      layout.push({
        id: layout.length,
        parent: p ? (ids.get(p) ?? null) : null,
        label,
        box: { left: r.left, top: r.top, right: r.right, bottom: r.bottom },
        layer: el.hasAttribute('data-push-offer')
          ? 'offer'
          : el.matches('[role="dialog"][aria-modal="true"], dialog[open]')
            ? 'modal'
            : undefined,
        flow: cs.position !== 'absolute' && cs.position !== 'fixed',
        inline: cs.display === 'inline',
        clipX: cs.overflowX !== 'visible',
        clipY: cs.overflowY !== 'visible',
        scrollX: cs.overflowX === 'auto' || cs.overflowX === 'scroll',
        scrollY: cs.overflowY === 'auto' || cs.overflowY === 'scroll',
        ellipsis: cs.textOverflow === 'ellipsis',
        content:
          !!ownText(el) || el.matches('button,input,textarea,select,img,svg,a[href],[role=button]'),
        bleed: {
          left: neg(cs.marginLeft),
          top: neg(cs.marginTop),
          right: neg(cs.marginRight),
          bottom: neg(cs.marginBottom),
        },
      })
      if (
        coarse &&
        el instanceof HTMLElement &&
        el.matches('.app-target:not(input, textarea, select)')
      ) {
        audit.push({
          label,
          surface: false,
          padding: { top: 0, right: 0, bottom: 0, left: 0 },
          gap: null,
          centers: null,
          target: { width: el.offsetWidth, height: el.offsetHeight },
        })
      }
      if (
        (el instanceof HTMLSelectElement ||
          el instanceof HTMLTextAreaElement ||
          (el instanceof HTMLInputElement &&
            [
              'text',
              'number',
              'password',
              'email',
              'search',
              'url',
              'tel',
              'date',
              'time',
              'datetime-local',
            ].includes(el.type))) &&
        !el.matches(':disabled')
      ) {
        const { ink, paper, opaque, placeholder } = fieldColors(el, cs)
        const select = el instanceof HTMLSelectElement
        const option = select ? el.querySelector('option:enabled:not(:checked)') : null
        const choice = option && fieldColors(option, getComputedStyle(option))
        const expected =
          document.documentElement.dataset.theme === 'light' && !el.closest('.stage')
            ? 'light'
            : 'dark'
        audit.push({
          label,
          surface: false,
          padding: { top: 0, right: 0, bottom: 0, left: 0 },
          gap: null,
          centers: null,
          field: {
            ink,
            paper,
            placeholder,
            option: choice ? { ink: choice.ink, paper: choice.paper } : undefined,
            select: select ? { opaque, scheme: cs.colorScheme, expected } : undefined,
            touch:
              coarse &&
              (select || el.matches('.app-target, .app-field, .edge-outline, .edge-error'))
                ? { width: el.offsetWidth, height: el.offsetHeight, font: parseFloat(cs.fontSize) }
                : undefined,
          },
        })
      }
      if (el.matches('button,input,textarea,select,a,[role=button]')) continue
      const bg = cs.backgroundColor
      const painted = bg !== 'transparent' && !/rgba\([^)]*,\s*0\)$/.test(bg)
      const ringed = ['Top', 'Right', 'Bottom', 'Left'].every(
        side => parseFloat(cs.getPropertyValue(`border-${side.toLowerCase()}-width`)) > 0
      )
      const flex = cs.display === 'flex' || cs.display === 'inline-flex'
      const grid = cs.display === 'grid' || cs.display === 'inline-grid'
      const kids = [...el.children].filter(c => {
        const k = getComputedStyle(c)
        return visible(c) && k.position !== 'absolute' && k.position !== 'fixed'
      })
      const centered =
        flex && cs.flexDirection === 'row' && cs.alignItems === 'center' && kids.length > 1
      const intent = el.getAttribute('data-action-grid')
      const actions =
        intent && kids.length > 1
          ? kids.map(child => {
              const { top, bottom } = child.getBoundingClientRect()
              const style = getComputedStyle(child)
              const icon = child.querySelector(':scope > svg')
              const active = child.matches(
                ':hover, :focus, :disabled, [aria-disabled="true"], [aria-pressed="true"], [aria-selected="true"], [aria-current], [aria-expanded="true"]'
              )
              return {
                top,
                bottom,
                radius: style.borderRadius,
                size: style.fontSize + ' ' + style.padding,
                icon: !!icon && visible(icon),
                tone:
                  active || intent === 'mixed' ? null : style.color + ' ' + style.backgroundColor,
              }
            })
          : undefined
      const gapOf = (v: string) => (v === 'normal' ? 0 : parseFloat(v) || 0)
      audit.push({
        label,
        actions,
        // A bottom sheet pads its bottom for the home indicator, under its grip.
        surface: (painted || ringed) && !el.hasAttribute('data-sheet'),
        padding: {
          top: parseFloat(cs.paddingTop) || 0,
          right: parseFloat(cs.paddingRight) || 0,
          bottom: parseFloat(cs.paddingBottom) || 0,
          left: parseFloat(cs.paddingLeft) || 0,
        },
        gap:
          (flex || grid) && kids.length > 1
            ? { row: gapOf(cs.rowGap), column: gapOf(cs.columnGap) }
            : null,
        centers:
          centered && cs.flexWrap === 'nowrap'
            ? kids.map(c => {
                const b = c.getBoundingClientRect()
                return (b.top + b.bottom) / 2
              })
            : null,
        wrapped:
          centered && cs.flexWrap !== 'nowrap'
            ? kids.map(c => {
                const b = c.getBoundingClientRect()
                return { top: b.top, bottom: b.bottom }
              })
            : null,
      })
    }
    // Group headings: the room between the text of a heading and the block above it, and the
    // block under it. A heading that is the first thing in a padded box or beside something has
    // no block above it.
    const inFlow = (el: Element) => {
      const k = getComputedStyle(el)
      return (
        visible(el) &&
        k.display !== 'contents' &&
        k.position !== 'absolute' &&
        k.position !== 'fixed'
      )
    }
    const sibling = (el: Element, way: 'previousElementSibling' | 'nextElementSibling') => {
      for (let s = el[way]; s; s = s[way]) {
        const r = s.getBoundingClientRect()
        if (inFlow(s) && r.height > 0) return r
      }
      return null
    }
    const near = (el: Element, way: 'previousElementSibling' | 'nextElementSibling') => {
      for (let at: Element = el; at.parentElement && at !== document.body; at = at.parentElement) {
        const r = sibling(at, way)
        if (r) return r
        const p = at.parentElement
        const pc = getComputedStyle(p)
        const padded =
          parseFloat(way === 'previousElementSibling' ? pc.paddingTop : pc.paddingBottom) > 0 ||
          parseFloat(way === 'previousElementSibling' ? pc.borderTopWidth : pc.borderBottomWidth) >
            0
        if (padded || pc.overflowY !== 'visible' || p.matches('[role=dialog],dialog,main'))
          return null
      }
      return null
    }
    for (const el of document.querySelectorAll('h2,h3,h4,h5,h6,p,span,div,legend')) {
      const cs = getComputedStyle(el)
      const caps = cs.textTransform === 'uppercase' && !!ownText(el) && cs.display === 'block'
      if (!caps && !el.matches('h2,h3,h4,h5,h6')) continue
      if (!visible(el) || el.closest('button,a,[role=button],[role=tab],[role=option]')) continue
      // A field's own label heads only that field.
      if (
        el.parentElement?.matches('label') &&
        el.parentElement.querySelector('input,select,textarea')
      )
        continue
      const r = el.getBoundingClientRect()
      if (r.height === 0) continue
      // The text in a fixed-height flex heading can sit at either end of the row.
      // Its children delimit the visible content, even when padding is symmetric.
      const content =
        cs.display === 'flex' && !ownText(el)
          ? [...el.children].filter(inFlow).map(child => child.getBoundingClientRect())
          : []
      const top = content.length
        ? Math.min(...content.map(box => box.top))
        : r.top + parseFloat(cs.paddingTop) + parseFloat(cs.borderTopWidth)
      const bottom = content.length
        ? Math.max(...content.map(box => box.bottom))
        : r.bottom - parseFloat(cs.paddingBottom) - parseFloat(cs.borderBottomWidth)
      const before = near(el, 'previousElementSibling')
      if (!before || before.bottom > top + 1) continue
      const after = near(el, 'nextElementSibling')
      audit.push({
        label: describe(el),
        surface: false,
        padding: { top: 0, right: 0, bottom: 0, left: 0 },
        gap: null,
        centers: null,
        heading: {
          above: top - before.bottom,
          below: after && after.top >= bottom - 1 ? after.top - bottom : null,
        },
      })
    }
    // A radio or check at the start of a row: how far its center is from the middle of the
    // first line of the row's text.
    for (const el of document.querySelectorAll(
      'input[type=radio],input[type=checkbox],[role=radio],[role=checkbox]'
    )) {
      if (ownText(el) || (el as HTMLElement).innerText?.trim()) continue
      // A button that draws its box inside its own padding is measured by that box.
      const drawn = [...el.querySelectorAll('*')].find(
        d => parseFloat(getComputedStyle(d).borderTopWidth) > 0
      )
      const box = (drawn ?? el).getBoundingClientRect()
      if (box.width === 0 || box.height === 0) continue
      if (!el.checkVisibility({ visibilityProperty: true })) continue
      let row: Element | null = el.closest('label')
      for (let up = el.parentElement, i = 0; !row && up && i < 4; up = up.parentElement, i++)
        if ((up as HTMLElement).innerText?.trim()) row = up
      if (!row) continue
      const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT)
      let line: DOMRect | null = null
      for (let t = walker.nextNode(); t && !line; t = walker.nextNode()) {
        if (!t.textContent?.trim() || el.contains(t) || !t.parentElement) continue
        if (unseen.has(t.parentElement) || !visible(t.parentElement)) continue
        const range = document.createRange()
        range.selectNodeContents(t)
        line = range.getClientRects()[0] ?? null
      }
      if (!line || box.right > line.left + 1) continue
      audit.push({
        label: describe(row),
        surface: false,
        padding: { top: 0, right: 0, bottom: 0, left: 0 },
        gap: null,
        centers: null,
        mark: { offset: (box.top + box.bottom) / 2 - (line.top + line.bottom) / 2 },
      })
    }
    return { layout, audit, frame: { width: innerWidth, height: innerHeight, safe } }
  })
