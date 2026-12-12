import type { ReadableRow } from './readable'

const esc = (s: string) =>
  s
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')

const page = (title: string, body: string) => `<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>${esc(title)}</title>
<style>
:root{color-scheme:light dark;font:100%/1.55 system-ui,sans-serif}
body{max-width:44rem;margin:auto;padding:1rem;overflow-wrap:anywhere}
h1{font-size:1.35rem;margin-block:.75rem}
article{border-top:1px solid color-mix(in srgb,CanvasText 20%,transparent);padding:1rem 0}
header,nav{display:flex;align-items:baseline;gap:.5rem 1rem;flex-wrap:wrap}
time,small{font-size:.875rem;color:color-mix(in srgb,CanvasText 78%,Canvas)}
p{white-space:pre-wrap;margin:.3rem 0}
a{display:inline-block;padding-block:.65rem;text-underline-offset:.2rem}
a:focus-visible{outline:2px solid currentColor;outline-offset:2px}
</style></head><body><main>${body}</main></body></html>`

const iso = (seconds: number) => new Date(seconds * 1000).toISOString()
const date = (seconds: number) => iso(seconds).slice(0, 10)
const stem = (n: number) => 'messages-' + String(n).padStart(4, '0')

export const partName = (n: number) => stem(n)

function article(m: ReadableRow) {
  const sent = iso(m.created_at)
  const name = m.author.display_name || m.author.username
  const handle =
    typeof m.id === 'number' ? `<small><bdi>@${esc(m.author.username)}</bdi></small>` : ''
  const text = `<p dir="auto">${esc(m.content)}</p>`
  const file = m.attachment
    ? `<small>File name only · <bdi>${esc(m.attachment.filename)}</bdi></small>`
    : ''
  const poll = m.poll
    ? `<p dir="auto">${esc(m.poll.question)}</p><ol>${m.poll.options
        .map(o => `<li dir="auto">${esc(o)}</li>`)
        .join('')}</ol>`
    : ''
  return `<article><header><strong><bdi>${esc(name)}</bdi></strong>${handle}
<time datetime="${sent}">${sent.slice(0, 19).replace('T', ' ')} UTC</time>
${m.edited_at === null ? '' : '<small>Edited</small>'}</header>
${m.content === m.poll?.question ? '' : text}${poll}${file}</article>`
}

export interface Volume {
  n: number
  count: number
  start: number
  end: number
}

export function exportPage(
  title: string,
  depth: number,
  rows: ReadableRow[],
  n: number,
  more: boolean
) {
  const navigation = `<nav aria-label="Messages">
<a href="${'../'.repeat(depth)}index.html">All pages</a>
${n > 1 ? `<a href="${stem(n - 1)}.html" rel="prev">Earlier</a>` : ''}
${more ? `<a href="${stem(n + 1)}.html" rel="next">Later</a>` : ''}
</nav>`
  return page(
    title,
    `${navigation}<h1><bdi>${esc(title)}</bdi> · Page ${n}</h1>
${rows.map(article).join('\n')}${navigation}`
  )
}

export function exportIndex(title: string, prefix: string, volumes: Volume[], omitted: number) {
  const root = prefix
    .split('/')
    .map(p => encodeURIComponent(p))
    .join('/')
  const count = volumes.reduce((n, v) => n + v.count, 0)
  const links = volumes
    .map(
      v =>
        `<li><a href="./${esc(root)}/${stem(v.n)}.html">${date(v.start)} to ${date(v.end)}</a> · ${v.count} messages</li>`
    )
    .join('\n')
  return page(
    'RChat export',
    `<h1><bdi>${esc(title)}</bdi></h1>
<p>${count} messages · ${omitted} skipped</p>
<p>Anyone with this file can read these messages. Times are in UTC.</p><ol>${links}</ol>`
  )
}
