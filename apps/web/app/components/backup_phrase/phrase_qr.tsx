'use client'

import { useEffect, useMemo, useState, useSyncExternalStore } from 'react'
import { Download, FileDown, Printer } from 'lucide-react'
import { Button, Cover } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { P2P_PHRASE_LENGTH } from '../../lib/backup_phrase'
import {
  KEY_DOT,
  KEY_PATH,
  artLayout,
  qrMatrix,
  qrSvg,
  sheetAction,
  sheetHtml,
} from '../../lib/backup_qr'
import { useAccount } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import { useStore } from '../../lib/store'
import { time } from '../../lib/platform/time'
import { coverBoxLook } from '../../lib/controls'

const LOGO_SRC = '/rchat_logo.png'
const LOGO_WIDTH = 352
const PNG_SCALE = 12

const loadImage = (src: string) =>
  new Promise<HTMLImageElement | null>(resolve => {
    if (!src) return resolve(null)
    const img = new Image()
    img.onload = () => resolve(img)
    img.onerror = () => resolve(null)
    img.src = src
  })

let logoCache: Promise<string> | null = null

// The logo, scaled down once and inlined, so saved and printed files stand alone.
const logoDataUri = () =>
  (logoCache ??= loadImage(LOGO_SRC).then(img => {
    const canvas = img ? document.createElement('canvas') : null
    const ctx = canvas?.getContext('2d')
    if (!img || !canvas || !ctx) {
      logoCache = null
      return ''
    }
    canvas.width = LOGO_WIDTH
    canvas.height = Math.round((LOGO_WIDTH * img.naturalHeight) / img.naturalWidth)
    ctx.imageSmoothingQuality = 'high'
    ctx.drawImage(img, 0, 0, canvas.width, canvas.height)
    return canvas.toDataURL('image/png')
  }))

const useLogo = () => {
  const [logo, setLogo] = useState('')
  useEffect(() => {
    let live = true
    void logoDataUri().then(uri => {
      if (live) setLogo(uri)
    })
    return () => {
      live = false
    }
  }, [])
  return logo
}

const svgUri = (svg: string) => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`

const qrPng = async (words: string[], logo: string) => {
  const m = qrMatrix(words)
  const s = PNG_SCALE
  const canvas = document.createElement('canvas')
  canvas.width = canvas.height = m.size * s
  const ctx = canvas.getContext('2d')
  if (!ctx) return null
  ctx.fillStyle = '#fff'
  ctx.fillRect(0, 0, canvas.width, canvas.height)
  ctx.fillStyle = '#000'
  m.dark.forEach((row, y) =>
    row.forEach((dark, x) => {
      if (dark) ctx.fillRect(x * s, y * s, s, s)
    })
  )
  if (m.hole.side) {
    const art = artLayout(m.hole)
    const img = await loadImage(logo)
    if (img) {
      ctx.imageSmoothingQuality = 'high'
      ctx.drawImage(img, art.logo.x * s, art.logo.y * s, art.logo.w * s, art.logo.h * s)
    }
    ctx.save()
    ctx.translate(art.key.x * s, art.key.y * s)
    ctx.scale((art.key.size * s) / 24, (art.key.size * s) / 24)
    ctx.lineWidth = 2
    ctx.lineCap = 'round'
    ctx.lineJoin = 'round'
    ctx.strokeStyle = '#000'
    ctx.stroke(new Path2D(KEY_PATH))
    ctx.beginPath()
    ctx.arc(KEY_DOT.cx, KEY_DOT.cy, KEY_DOT.r, 0, Math.PI * 2)
    ctx.fill()
    ctx.restore()
  }
  return new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/png'))
}

const today = () => {
  const d = new Date(time().now())
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
}

const hostOf = (origin: string) => {
  try {
    return new URL(origin).host
  } catch {
    return origin
  }
}

// Black on white with a quiet zone in both themes. While hidden, nothing of the phrase is drawn.
export function PhraseQr({
  words,
  hidden,
  onShow,
}: {
  words: string[]
  hidden: boolean
  onShow?: () => void
}) {
  const logo = useLogo()
  const src = useMemo(() => (hidden ? null : svgUri(qrSvg(words, logo))), [hidden, words, logo])
  const box = 'aspect-square w-full max-w-64 rounded-xl'
  if (src)
    return (
      <img
        src={src}
        alt={
          words.length === P2P_PHRASE_LENGTH
            ? 'QR code of the P2P phrase'
            : 'QR code of the backup phrase'
        }
        draggable={false}
        className={`${box} block bg-white`}
      />
    )
  const cover = `${box} ${coverBoxLook}`
  if (!onShow) return <div className={cover}>Hidden in streamer mode</div>
  return (
    <div className={`${box} flex`}>
      <Cover onClick={onShow} place="h-full">
        Hidden in streamer mode. Show QR code
      </Cover>
    </div>
  )
}

const noSubscribe = () => () => {}

// Saving and printing work while the phrase is hidden: nothing of it is drawn on screen.
export function PhraseExport({
  words,
  kind,
  name,
}: {
  words: string[]
  kind: 'account' | 'p2p'
  name?: string
}) {
  const account = useAccount()
  const { shareOrigin, lifetime } = account
  const mark = lifetime.sessionMark()
  const username = useStore(s => s.me?.username ?? '')
  const action = sheetAction(
    useSyncExternalStore<boolean | null>(
      noSubscribe,
      () => sharing().canPrint(),
      () => null
    )
  )
  const [note, setNote] = useState<string | null>(null)
  const filename = kind === 'p2p' ? 'rchat-p2p-phrase' : 'rchat-backup-phrase'

  const savePng = async () => {
    setNote(null)
    const blob = await qrPng(words, await logoDataUri())
    if (mark !== lifetime.sessionMark()) return
    if (!blob || !sharing(account).saveBlob(`${filename}.png`, blob))
      setNote("Couldn't save the image")
  }
  const saveSvg = async () => {
    setNote(null)
    const svg = qrSvg(words, await logoDataUri())
    if (mark !== lifetime.sessionMark()) return
    if (!sharing(account).saveBlob(`${filename}.svg`, new Blob([svg], { type: 'image/svg+xml' })))
      setNote("Couldn't save the image")
  }
  const sheet = async () =>
    sheetHtml({
      words,
      kind,
      account: name ?? (kind === 'account' ? username : ''),
      host: kind === 'account' ? hostOf(shareOrigin) : '',
      date: today(),
      svg: qrSvg(words, await logoDataUri()),
    })
  const print = async () => {
    setNote(null)
    if (!(await sharing().print(await sheet()))) setNote("Couldn't open printing")
  }
  // Where this app can't print, the sheet is saved to print from a browser.
  const saveSheet = async () => {
    setNote(null)
    const blob = new Blob([await sheet()], { type: 'text/html' })
    if (mark !== lifetime.sessionMark()) return
    if (!sharing(account).saveBlob(`${filename}.html`, blob)) setNote("Couldn't save the sheet")
  }

  return (
    <Stack gap="2xs">
      <Row gap="2xs" wrap>
        <Button icon={Download} onClick={() => void savePng()}>
          Save PNG
        </Button>
        <Button icon={Download} onClick={() => void saveSvg()}>
          Save SVG
        </Button>
        <span className="grid">
          <Surface
            as="span"
            aria-hidden="true"
            row
            pad="md"
            inset="chip"
            gap="xs"
            tone="plain"
            radius="full"
            text="sm"
            look="font-medium pointer-coarse:min-h-11 pointer-coarse:min-w-11"
            place="invisible col-start-1 row-start-1"
          >
            <FileDown size={16} />
            Save sheet
          </Surface>
          {action === 'print' && (
            <Button
              icon={Printer}
              onClick={() => void print()}
              place="col-start-1 row-start-1 justify-self-start"
            >
              Print
            </Button>
          )}
          {action === 'save' && (
            <Button
              icon={FileDown}
              onClick={() => void saveSheet()}
              place="col-start-1 row-start-1 justify-self-start"
            >
              Save sheet
            </Button>
          )}
        </span>
      </Row>
      {note && (
        <p role="alert" className="text-xs text-error">
          {note}
        </p>
      )}
    </Stack>
  )
}
