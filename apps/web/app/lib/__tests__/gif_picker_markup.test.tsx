import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { EmojiPicker, switchedTab } from '../../components/emoji_picker'
import { isMissingGifProvider } from '../../components/gif_picker'
import { ApiError } from '../api'
import { ManageMyGifs } from '../../components/gif_library'
import { AccountProvider } from '../client/react'
import { openGifLibrary } from '../gif_library'
import { memoryRecords } from '../platform/memory_records'
import { testAccount } from './test_account'

const draw = (which: 'emoji' | 'gifs' | 'reaction', provider = false, configure = false) => {
  const account = testAccount('ann')
  const library = openGifLibrary(account, null, memoryRecords())!
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <EmojiPicker
        anchor={null}
        onClose={() => {}}
        onPick={() => {}}
        tabs={
          which === 'reaction'
            ? undefined
            : {
                selected: which,
                select: () => {},
                local: { library, attach: async () => false },
                online: provider ? { instant: true, pick: () => true } : null,
                configure: configure ? () => {} : undefined,
              }
        }
      />
    </AccountProvider>
  )
}

describe('shared expression picker', () => {
  test('library settings reveal no names, file chooser or search until requested', () => {
    const account = testAccount('ann')
    const drawSettings = () =>
      renderToStaticMarkup(
        <AccountProvider session={account}>
          <ManageMyGifs />
        </AccountProvider>
      )
    expect(drawSettings()).toContain('Manage My GIFs')
    expect(drawSettings()).not.toContain('Search my GIFs')
    expect(drawSettings()).not.toContain('type="file"')
    Object.assign(account.store.getInitialState(), { guest: true })
    expect(drawSettings()).toBe('')
  })

  test('the GIF tab starts with a personal search and an explicit file picker', () => {
    const html = draw('gifs')
    expect(html.match(/role="dialog"/g)).toHaveLength(1)
    expect(html.match(/role="tab"/g)).toHaveLength(2)
    expect(html).toContain('role="tabpanel"')
    expect(html).toMatch(/aria-selected="true"[^>]*>GIFs/)
    expect(html).toContain('accept="image/gif,.gif"')
    expect(html).toContain('aria-label="Import GIFs"')
    expect(html).toContain('aria-label="Search my GIFs"')
    expect(html).not.toContain('Online')
    expect(draw('gifs', true)).toContain('Online')
    expect(draw('gifs', true)).not.toContain('Search online GIFs')
  })

  test('emoji preselection does not mount either GIF source and reactions do not have tabs', () => {
    const html = draw('emoji', true)
    expect(html).toMatch(/aria-selected="true"[^>]*>Emoji/)
    expect(html).not.toContain('type="file"')
    expect(html).not.toContain('data-online-gifs')
    expect(draw('reaction')).not.toContain('role="tab"')
  })

  test('the site administrator can open GIF provider settings from the empty online tab', () => {
    expect(draw('gifs', false, true)).toContain('Configure GIF provider')
    expect(draw('gifs', true, true)).not.toContain('Configure GIF provider')
    expect(draw('gifs')).not.toContain('Configure GIF provider')
  })

  test('recognizes the server refusal for an unavailable GIF provider', () => {
    const missing = new ApiError('GIFs are turned off on this site', 404, {
      error: 'GIFs are turned off on this site',
      reason: { kind: 'off_site', control: 'gifs' },
    })
    expect(isMissingGifProvider(missing)).toBe(true)
    expect(isMissingGifProvider(new ApiError('Not found', 404))).toBe(false)
  })

  test('keyboard selection wraps in either direction and leaves unrelated keys alone', () => {
    expect(switchedTab('emoji', 'ArrowLeft')).toBe('gifs')
    expect(switchedTab('gifs', 'ArrowRight')).toBe('emoji')
    expect(switchedTab('emoji', 'End')).toBe('gifs')
    expect(switchedTab('gifs', 'Home')).toBe('emoji')
    expect(switchedTab('emoji', 'Tab')).toBeNull()
  })
})
