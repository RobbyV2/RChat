import type { Page } from 'playwright-core'
import type { AuditNode } from '../apps/web/app/lib/layout_audit'
import type { LayoutNode } from '../apps/web/app/lib/layout_check'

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
    const ownText = (el: Element) =>
      [...el.childNodes]
        .filter(n => n.nodeType === 3)
        .map(n => (n.textContent ?? '').trim())
        .join(' ')
        .trim()
    const describe = (el: Element) => {
      const tag = el.tagName.toLowerCase()
      const role = el.getAttribute('role')
      const name =
        el.getAttribute('aria-label') ||
        el.getAttribute('title') ||
        el.getAttribute('placeholder') ||
        ''
      const t = ((el as HTMLElement).innerText || el.textContent || '')
        .trim()
        .replace(/\s+/g, ' ')
        .slice(0, 30)
      return `${tag}${role ? `[${role}]` : ''}${name ? `(${name.slice(0, 40)})` : ''}${t ? ` "${t}"` : ''}`
    }
    const visible = (el: Element) =>
      el.checkVisibility({ opacityProperty: true, visibilityProperty: true })
    // What only a screen reader gets (clipped to one pixel), with everything in it.
    const unseen = new WeakSet<Element>()
    for (const el of document.querySelectorAll('body *')) {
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
      const gapOf = (v: string) => (v === 'normal' ? 0 : parseFloat(v) || 0)
      audit.push({
        label,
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
    return { layout, audit, frame: { width: innerWidth, height: innerHeight, safe } }
  })
