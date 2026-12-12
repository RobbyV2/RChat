import { useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { EmojiPicker } from '../../../components/emoji_picker'
import { Button } from '../../../components/controls'
import { client } from '../../client/client'
import type { PickerTab } from '../../display'
import { openGifLibrary } from '../../gif_library'

const account = client.shown()
account.store.setState({ guest: false, me: { username: 'reader', servers: [] } as never })
const library = openGifLibrary(account, null)!
const asked: string[] = []
const page = async (q: string) => {
  asked.push(q)
  document.body.dataset.queries = JSON.stringify(asked)
  return { items: [], next: null }
}
Object.assign(account.api, {
  searchGifs: page,
  trendingGifs: () => page(''),
})

function Fixture() {
  const trigger = useRef<HTMLButtonElement>(null)
  const [tab, setTab] = useState<PickerTab | null>(null)
  const [file, setFile] = useState('')
  return (
    <>
      <Button ref={trigger} onClick={() => setTab('gifs')}>Open GIFs</Button>
      <output>{file}</output>
      {tab && (
        <EmojiPicker
          anchor={trigger.current}
          tabs={{
            selected: tab,
            select: setTab,
            local: {
              library,
              canAttach: true,
              attach: async (id, live) => {
                const picked = await library.attachment(id)
                if (!live()) return false
                setFile(picked.name)
                await library.used(id)
                return true
              },
            },
            online: { instant: false, pick: url => { setFile(url); return true } },
          }}
          onClose={() => setTab(null)}
          onPick={() => {}}
        />
      )}
    </>
  )
}
createRoot(document.body.appendChild(document.createElement('main'))).render(<Fixture />)
