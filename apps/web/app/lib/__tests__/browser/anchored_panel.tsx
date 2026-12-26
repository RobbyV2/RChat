import { useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { ConnectionButton } from '../../../components/call_details'
import { ChannelTopic } from '../../../components/channel_topic'
import { Anchored } from '../../../components/ui'
import { useCallStats } from '../../call_stats'

const reading = { ping: 25, jitter: 3, loss: 0 }
useCallStats.setState({
  reading: {
    ...reading,
    links: Array.from({ length: 30 }, (_, i) => ({
      ...reading,
      who: `Person ${i + 1}`,
      relayed: false,
    })),
  },
})

function Count() {
  const [n, setN] = useState(0)
  return <button onClick={() => setN(n + 1)}>Pressed {n}</button>
}

function Fixture() {
  const [open, setOpen] = useState(false)
  const [inner, setInner] = useState(false)
  const anchor = useRef<HTMLButtonElement>(null)
  const more = useRef<HTMLButtonElement>(null)
  return (
    <>
      <button ref={anchor} onClick={() => setOpen(!open)}>
        Open
      </button>
      <p data-outside>Outside</p>
      <ChannelTopic
        channel={{
          id: 1,
          name: 'Garden',
          kind: 'text',
          topic: 'First line\nSecond line\nThird line',
        }}
      />
      <ConnectionButton fixed={null} server={false} nameOf={who => who} />
      {open && (
        <Anchored anchor={{ el: anchor }} label="Panel" onClose={() => setOpen(false)}>
          {sheet => (
            <>
              <input aria-label="Text" />
              <Count />
              <output>{sheet ? 'sheet' : 'floating'}</output>
              <button ref={more} onClick={() => setInner(true)}>
                More
              </button>
            </>
          )}
        </Anchored>
      )}
      {inner && (
        <Anchored anchor={{ el: more }} raised label="Inner" onClose={() => setInner(false)}>
          inner
        </Anchored>
      )}
    </>
  )
}
createRoot(document.body.appendChild(document.createElement('main'))).render(<Fixture />)
