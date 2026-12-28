import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { InboxAction, InboxPanel } from '../../components/inbox'

describe('inbox markup', () => {
  test('role names are blurred in streamer mode like other names', () => {
    const html = renderToStaticMarkup(
      <InboxAction entry={{ kind: 'role', role: 'Crew', emoji: null }} />
    )
    expect(html).toContain('mentioned @<span class="streamer">Crew</span>')
    expect(
      renderToStaticMarkup(<InboxAction entry={{ kind: 'everyone', role: null, emoji: null }} />)
    ).toContain('mentioned @everyone')
  })

  test('the tabs control a labelled tab panel', () => {
    const html = renderToStaticMarkup(<InboxPanel />)
    const panel = /<div id="([^"]+)" role="tabpanel" aria-labelledby="([^"]+)"/.exec(html)
    expect(panel === null).toBe(false)
    const [, panelId, labelledBy] = panel ?? []
    const tab = new RegExp(`<button[^>]*id="${labelledBy}"[^>]*>`).exec(html)?.[0] ?? ''
    expect(tab).toContain('role="tab"')
    expect(tab).toContain('aria-selected="true"')
    expect(html.match(new RegExp(`aria-controls="${panelId}"`, 'g'))).toHaveLength(4)
    expect(html).toContain('tabindex="-1"')
  })

  test('the header separates two independently scrollable rows of choices', () => {
    const html = renderToStaticMarkup(<InboxPanel />)
    expect(html).toMatch(/<header[^>]*gap-\(--space-2xs\)/)
    expect(html).toMatch(/role="tablist" aria-label="Inbox"[^>]*flex-1 overflow-x-auto/)
    expect(html).toMatch(
      /role="group" aria-label="Notification kinds"[^>]*shrink-0 overflow-x-auto/
    )
    expect(html).toMatch(/<button[^>]*aria-pressed="true"[^>]*>All kinds<\/button>/)
  })
})
