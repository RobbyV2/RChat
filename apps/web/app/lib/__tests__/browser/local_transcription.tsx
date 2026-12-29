import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { TranscriptAction, TranscriptionSettings } from '../../../components/transcription'
import { NoticeStack } from '../../../components/notice_stack'
import { client } from '../../client/client'
import { AccountProvider } from '../../client/react'
import { reader } from './reader'

const account = client.shown()
account.store.setState({ guest: false, me: reader })

function Fixture() {
  const [source, setSource] = useState<File>()
  return (
    <AccountProvider session={account}>
      <input type="file" onChange={e => setSource(e.target.files?.[0])} />
      {source && <TranscriptAction source={source} name={source.name} />}
      <TranscriptionSettings />
      <div className="banner-stack">
        <NoticeStack sessions={[account]} />
      </div>
    </AccountProvider>
  )
}

createRoot(document.body.appendChild(document.createElement('main'))).render(<Fixture />)
