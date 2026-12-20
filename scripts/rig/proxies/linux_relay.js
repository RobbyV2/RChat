/* global window, document, sessionStorage, fetch, FormData, Blob, RTCPeerConnection, setTimeout, location */
// Runs inside the actual WebKitGTK smoke app. Synthetic credentials arrive from
// the in-memory fixture, and never go in a URL or in the app's printed verdict.
;(() => {
  if (window !== window.top) return
  const invoke = (command, args = {}) => window.__TAURI_INTERNALS__.invoke(command, args)
  const check = (ok, why) => {
    if (!ok) throw new Error(why)
  }
  // Send real Opus and VP8 over the relay without using a microphone or camera.
  // The remote peer must receive audio and display a decoded video frame.
  function call(a, b) {
    const context = new window.AudioContext()
    const audio = context.createMediaStreamDestination()
    const tone = context.createOscillator()
    tone.connect(audio)
    tone.start()
    void context.resume()
    a.addTrack(audio.stream.getAudioTracks()[0], audio.stream)
    const canvas = document.createElement('canvas')
    canvas.width = 160
    canvas.height = 120
    document.body.append(canvas)
    const painter = canvas.getContext('2d')
    const picture = canvas.captureStream(10)
    let count = 0
    const frames = window.setInterval(() => {
      painter.fillStyle = ++count % 2 ? '#e8e8ff' : '#ff8888'
      painter.fillRect(0, 0, canvas.width, canvas.height)
    }, 100)
    a.addTrack(picture.getVideoTracks()[0], picture)
    const video = document.createElement('video')
    video.muted = true
    document.body.append(video)
    b.ontrack = event => {
      if (event.track.kind === 'video') {
        video.srcObject = new window.MediaStream([event.track])
        void video.play()
      }
    }
    return {
      async playing() {
        for (let i = 0; i < 80; i++) {
          const stats = Array.from((await b.getStats()).values()).filter(
            report => report.type === 'inbound-rtp'
          )
          if (
            stats.some(report => report.kind === 'audio' && report.packetsReceived > 0) &&
            stats.some(report => report.kind === 'video' && report.bytesReceived > 0) &&
            video.videoWidth > 0 &&
            video.readyState >= 2
          )
            return true
          await new Promise(resolve => setTimeout(resolve, 100))
        }
        return false
      },
      stop() {
        window.clearInterval(frames)
        picture.getTracks().forEach(track => track.stop())
        tone.stop()
        void context.close()
      },
    }
  }
  let step = 'start'
  const test = async () => {
    step = 'read'
    const state = await invoke('network_state')
    step = 'fixture'
    const {
      data: [first, second],
      sessions,
      resuming,
    } = JSON.parse(document.getElementById('fixture').textContent)
    check(state.enabled, 'policy')
    if (state.held === 'paused') {
      step = 'held'
      for (const config of [first, second]) {
        const blocked = await invoke('network_ice', config).then(
          () => false,
          () => true
        )
        check(blocked, 'policy')
        const held = await fetch(config.origin + '/api/v1/network/self', {
          cache: 'no-store',
        }).then(
          response => !response.ok,
          () => true
        )
        check(held, 'policy')
      }
      if (!resuming) return 'paused'
      step = 'resume'
      sessionStorage.setItem('resume', 'yes')
      await invoke('network_pause', { paused: false })
      return
    }
    check(!state.held && (!resuming || sessionStorage.getItem('resume') === 'yes'), 'policy')
    for (const [index, config] of [first, second].entries()) {
      step = 'network-check'
      const response = await fetch(config.origin + '/api/v1/network/self', { cache: 'no-store' })
      check(response.ok, 'upstream')
      const request = await response.json()
      check(request.client_address === '127.0.0.3', 'proxy-address')
      let token = sessions[index]
      const api = async (path, payload) => {
        const headers = {}
        if (token) headers.Authorization = 'Bearer ' + token
        const options = { headers }
        if (payload !== undefined) {
          options.method = 'POST'
          if (payload instanceof FormData) options.body = payload
          else {
            options.body = JSON.stringify(payload)
            headers['Content-Type'] = 'application/json'
          }
        }
        step += '-fetch'
        const reply = await fetch(config.origin + '/api/v1/' + path, options)
        step += '-status'
        check(reply.ok, 'upstream')
        return reply.json()
      }
      if (!resuming) {
        step = 'login'
        token = (
          await api('auth/login', { username: config.username, password: 'fixture-strong-pass-8' })
        ).token
      }
      check(!!token, 'upstream')
      step = 'upload'
      const form = new FormData()
      const contents = 'test'.repeat(1024)
      form.append('file', new Blob([contents], { type: 'text/plain' }), 'route.txt')
      const media = await api('media', form)
      check(media.size === contents.length && media.filename === 'route.txt', 'delivery')
      step = 'chat'
      const message = await api('channels/' + config.channel + '/messages', {
        content: 'route check',
        media_id: media.id,
      })
      check(message.content === 'route check' && message.media?.id === media.id, 'delivery')
      step = 'download'
      const downloaded = await fetch(config.origin + '/api/v1/media/' + media.id, {
        headers: { Authorization: 'Bearer ' + token },
      })
      check(downloaded.ok && (await downloaded.text()) === contents, 'delivery')
      step = 'ice-offer'
      const { ice_servers: iceServers } = await api('p2p/ice')
      const offer = iceServers.find(entry => entry.username)
      config.servers = [{ ...offer, urls: offer.urls[0] }]
      step = 'grant'
      config.ticket = await api('relay/ticket', {})
    }
    step = 'direct-exception'
    check((await invoke('network_ice', second)).kind === 'direct', 'direct')
    second.owner = { kind: 'identity', id: second.owner.id + '/second' }
    const ports = []
    const endpoint = async config => {
      step = 'ticket'
      check((await invoke('network_ice', { ...config, ticket: null })).kind === 'ticket', 'ticket')
      step = 'network-ice'
      const result = await invoke('network_ice', config)
      check(result.kind === 'relay' && result.servers.length === 1, 'relay')
      const turn = result.servers[0]
      check(/^turn:127\.0\.0\.1:\d+\?transport=tcp$/.test(turn.urls), 'tunnel')
      ports.push(turn.urls)
      return new RTCPeerConnection({ iceServers: [turn], iceTransportPolicy: 'relay' })
    }
    const a = await endpoint(first)
    const b = await endpoint(second)
    check(ports[0] !== ports[1], 'shared-listener')
    let bad = false
    let relayed = 0
    const ice = (from, to) => {
      const pending = []
      from.onicecandidate = ev => {
        const item = ev.candidate
        if (!item?.candidate) return
        if (!item.candidate.includes(' typ relay ')) {
          bad = true
          return
        }
        relayed++
        if (to.remoteDescription) void to.addIceCandidate(item)
        else pending.push(item)
      }
      return async () => {
        for (const item of pending) await to.addIceCandidate(item)
      }
    }
    const addedA = ice(a, b)
    const addedB = ice(b, a)
    step = 'call'
    const media = call(a, b)
    step = 'channel'
    const send = a.createDataChannel('network')
    const opened = new Promise(resolve => {
      send.onopen = resolve
    })
    const received = new Promise(resolve => {
      b.ondatachannel = event => {
        event.channel.onmessage = message => resolve(message.data)
      }
    })
    step = 'negotiate'
    await a.setLocalDescription(await a.createOffer())
    await b.setRemoteDescription(a.localDescription)
    await addedA()
    await b.setLocalDescription(await b.createAnswer())
    await a.setRemoteDescription(b.localDescription)
    await addedB()
    step = 'open'
    await Promise.race([
      opened,
      new Promise((_, reject) =>
        setTimeout(
          () =>
            reject(
              Error(
                'no-channel-' + relayed + '-' + a.iceConnectionState + '-' + b.iceConnectionState
              )
            ),
          20000
        )
      ),
    ])
    step = 'transmit'
    send.send('isolated')
    check((await received) === 'isolated', 'delivery')
    step = 'playback'
    check(await media.playing(), 'delivery')
    check(!bad && relayed >= 2, 'unexpected-ice')
    if (resuming) {
      media.stop()
      a.close()
      b.close()
      return 'resumed-data'
    }
    // Pause while the channel and its two relay sockets are still live.
    step = 'pause'
    await invoke('network_pause', { paused: true })
  }
  window.addEventListener('load', () =>
    test().then(
      verdict => {
        if (verdict) location.href = 'smoke://pass/' + verdict
      },
      error => {
        const reason = String(error?.message ?? error)
        if (
          [
            'Load failed',
            'Failed to fetch',
            'The string did not match the expected pattern.',
          ].includes(reason)
        )
          step += '-load'
        const safe =
          /^(?:policy|upstream|proxy-address|direct|ticket|relay|tunnel|shared-listener|no-channel-[\w-]+|delivery|unexpected-ice)$/.test(
            reason
          )
            ? reason
            : [
                  'SyntaxError',
                  'TypeError',
                  'ReferenceError',
                  'NetworkError',
                  'SecurityError',
                ].includes(error?.name)
              ? error.name
              : 'failed'
        location.href = 'smoke://fail/' + step + '-' + safe
      }
    )
  )
})()
