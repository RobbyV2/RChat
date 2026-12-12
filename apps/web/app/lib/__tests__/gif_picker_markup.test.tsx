import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { EmojiPicker, switchedTab } from '../../components/emoji_picker'
import { AccountProvider } from '../client/react'
import { openGifLibrary } from '../gif_library'
import { memoryRecords } from '../platform/memory_records'
import { testAccount } from './test_account'

const draw = (which: 'emoji' | 'gifs' | 'reaction', provider = false) => {
  const account = testAccount('ann')
  const library = openGifLibrary(account, null, memoryRecords())!
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <EmojiPicker
        anchor={null}
        onClose={() => {}}
        onPick={() => {}}
        tabs={which === 'reaction' ? undefined : {
          selected: which,
          select: () => {},
          local: { library, canAttach: true, attach: async () => false },
          online: provider ? { instant: true, pick: () => true } : null,
        }}
      />
    </AccountProvider>
  )
}

describe('shared expression picker', () => {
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

  test('keyboard selection wraps in either direction and leaves unrelated keys alone', () => {
    expect(switchedTab('emoji', 'ArrowLeft')).toBe('gifs')
    expect(switchedTab('gifs', 'ArrowRight')).toBe('emoji')
    expect(switchedTab('emoji', 'End')).toBe('gifs')
    expect(switchedTab('gifs', 'Home')).toBe('emoji')
    expect(switchedTab('emoji', 'Tab')).toBeNull()
  })
})
