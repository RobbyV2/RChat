// HTTPS fixtures for publish_cli.ts. Every accepted message must carry the
// exact reviewed text and link, authenticated only with this service's key.
export const secrets = {
  social: crypto.randomUUID(),
  matrix: crypto.randomUUID(),
  xmpp: crypto.randomUUID(),
  video: crypto.randomUUID(),
}
export const sender = '@writer:example.org'
export const room = '!garden:example.org'
export const who = '/_matrix/client/v3/account/whoami'
export const state = '/_matrix/client/v3/rooms/' + room + '/state'
export const send = '/_matrix/client/v3/rooms/' + room + '/send/m.room.message/'
export const title = 'A patch of teal'
export const requests: string[] = []
export const fixture = { mode: 'normal', text: '', video: '' }
export const plain = Buffer.from('\0writer\0' + secrets.xmpp).toString('base64')
const deny = () => new Response(null, { status: 400 })

async function matrix(request: Request, url: URL, path: string) {
  if (request.method === 'GET' && path === who) {
    if (fixture.mode === 'redirect') return Response.redirect(url.origin + '/unexpected', 307)
    return Response.json({ user_id: sender, is_guest: false })
  }
  if (request.method === 'GET' && path === state) {
    const event = (type: string, state_key = '', content = {}) => ({
      room_id: room,
      sender,
      type,
      state_key,
      content,
    })
    const events = [event('m.room.create'), event('m.room.member', sender, { membership: 'join' })]
    if (fixture.mode === 'encrypted') events.push(event('m.room.encryption'))
    return Response.json(events)
  }
  if (request.method === 'PUT' && path.startsWith(send) && path.length > send.length) {
    const message = await request.json()
    if (
      message.msgtype !== 'm.text' ||
      message.body !== fixture.text ||
      JSON.stringify(message['m.mentions']) !== '{}'
    )
      return deny()
    return Response.json({ event_id: '$test' })
  }
  return deny()
}

async function peertube(request: Request, path: string) {
  if (request.method === 'GET' && path === '/api/v1/users/me') {
    return Response.json({ videoChannels: [{ id: fixture.mode === 'unowned' ? 12 : 7 }] })
  }
  if (request.method === 'POST' && path === '/api/v1/videos/upload') {
    const form = await request.formData()
    const video = form.get('videofile')
    if (
      !(video instanceof File) ||
      video.name !== 'video.webm' ||
      video.type !== 'video/webm' ||
      !Buffer.from(await video.arrayBuffer()).equals(await Bun.file('clip.webm').bytes()) ||
      form.get('channelId') !== '7' ||
      form.get('privacy') !== '1' ||
      form.get('name') !== title ||
      form.get('description') !== fixture.video ||
      form.get('waitTranscoding') !== 'true'
    )
      return deny()
    return Response.json({ video: { id: 23 } })
  }
  if (request.method === 'GET' && path === '/api/v1/videos/23') {
    return Response.json({
      id: 23,
      name: title,
      isLocal: true,
      channel: { id: 7 },
      privacy: { id: 1 },
    })
  }
  return deny()
}

const bosh = 'http://jabber.org/protocol/httpbind'
const sasl = 'urn:ietf:params:xml:ns:xmpp-sasl'
const bind = 'urn:ietf:params:xml:ns:xmpp-bind'
const features = (value: string) =>
  `<s:features xmlns:s="http://etherx.jabber.org/streams">${value}</s:features>`
let previous = 0

async function xmpp(request: Request) {
  const frame = Bun.XML.parse(await request.text()).body as Bun.XML.Element
  const rid = Number(frame['@rid'])
  const step = requests.length
  if (frame['@xmlns'] !== bosh || !Number.isSafeInteger(rid) || rid < 1) return deny()
  if (step > 1 && (rid !== previous + 1 || frame['@sid'] !== 'test')) return deny()
  previous = rid
  const reply = (payload: string, attrs = '') =>
    new Response(`<body xmlns="${bosh}" ${attrs}>${payload}</body>`, {
      headers: { 'content-type': 'text/xml; charset=utf-8' },
    })
  if (step === 1 && frame['@to'] === 'example.org' && frame['@xmpp:version'] === '1.0') {
    if (frame.auth || frame.message) return deny()
    const mechanism = fixture.mode === 'anonymous' ? 'ANONYMOUS' : 'PLAIN'
    return reply(
      features(`<mechanisms xmlns="${sasl}"><mechanism>${mechanism}</mechanism></mechanisms>`),
      'sid="test"'
    )
  }
  const auth = frame.auth as Bun.XML.Element
  if (
    step === 2 &&
    auth?.['@mechanism'] === 'PLAIN' &&
    auth['@xmlns'] === sasl &&
    auth['#text'] === plain
  ) {
    return reply(`<success xmlns="${sasl}"/>`)
  }
  if (step === 3 && frame['@xmpp:restart'] === 'true') {
    return reply(features(`<bind xmlns="${bind}"/>`))
  }
  const iq = frame.iq as Bun.XML.Element
  if (step === 4 && iq?.['@type'] === 'set' && (iq.bind as Bun.XML.Element)?.['@xmlns'] === bind) {
    const user = fixture.mode === 'wrong-account' ? 'other' : 'writer'
    return reply(
      `<iq xmlns="jabber:client" id="${iq['@id']}" type="result"><bind xmlns="${bind}"><jid>${user}@example.org/desktop</jid></bind></iq>`
    )
  }
  const message = frame.message as Bun.XML.Element
  if (
    step === 5 &&
    message?.['@type'] === 'chat' &&
    message['@xmlns'] === 'jabber:client' &&
    message['@to'] === 'sam@example.net/phone' &&
    message.body === fixture.text
  )
    return reply('')
  if (step === 6 && frame['@type'] === 'terminate' && !message) return reply('', 'type="terminate"')
  return deny()
}

export async function receive(request: Request) {
  const url = new URL(request.url)
  const path = decodeURIComponent(url.pathname)
  requests.push(request.method + ' ' + path)
  if (url.search || request.headers.has('cookie')) return deny()
  const auth = request.headers.get('authorization')
  if (path === '/api/v1/statuses' && request.method === 'POST') {
    if (auth !== 'Bearer ' + secrets.social || !request.headers.get('idempotency-key'))
      return deny()
    const form = new URLSearchParams(await request.text())
    if (form.get('visibility') !== 'public' || form.get('status') !== fixture.text) return deny()
    return Response.json({ id: '42', visibility: 'public' })
  }
  if (path === '/http-bind' && request.method === 'POST' && !auth) return xmpp(request)
  if (auth === 'Bearer ' + secrets.matrix) return matrix(request, url, path)
  if (auth === 'Bearer ' + secrets.video) return peertube(request, path)
  return deny()
}
