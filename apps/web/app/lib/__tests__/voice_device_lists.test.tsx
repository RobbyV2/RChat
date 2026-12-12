import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { GuestMic } from '../../components/visit/room_voice_panel'
import { DeviceLists } from '../../components/voice_devices'
import { ManualTime } from '../clock'
import { DeviceSurvey } from '../device_list'
import { mediaHardware } from '../platform/media_devices'
import { VoiceDevices } from '../voice_devices'
import { controlHasTip } from './helpers/control_markup'

const controls = (speakers: boolean) =>
  new VoiceDevices(
    null,
    new DeviceSurvey(
      {
        ...mediaHardware,
        canRoute: () => speakers,
        canChooseOutput: () => speakers,
      },
      new ManualTime()
    )
  )

test('settings expose independent labelled groups and a single default choice per group', () => {
  const html = renderToStaticMarkup(<DeviceLists devices={controls(true)} />)
  const groups = [...html.matchAll(/role="radiogroup" aria-labelledby="([^"]+)"/g)]
  expect(groups).toHaveLength(3)
  expect(new Set(groups.map(match => match[1])).size).toBe(3)
  for (const [, name] of groups) {
    expect(html).toContain(`id="${name}"`)
    expect(html).toContain(`name="${name}"`)
  }
  expect(html.match(/type="radio"/g)).toHaveLength(3)
  expect(html.match(/System default/g)).toHaveLength(3)
  expect(html).toContain('Allow microphone access')
  expect(html).toContain('Allow camera access')
  expect(html).toContain('Choose other speakers')
})

test('the speaker shortcut starts with output, audio-only calls never offer camera access', () => {
  const html = renderToStaticMarkup(
    <DeviceLists devices={controls(false)} camera={false} first="audiooutput" />
  )
  expect(html.indexOf('Speaker output')).toBeLessThan(html.indexOf('Microphone input'))
  expect(html).toContain('system sound settings')
  expect(html).not.toContain('Choose other speakers')
  expect(html).not.toContain('Camera')
  expect(html).not.toContain('camera access')
})

test('the audio chooser remains available while staff mute the guest', () => {
  const html = renderToStaticMarkup(
    <GuestMic devices={controls(true)} muted disabled toggle={() => {}} />
  )
  expect(controlHasTip(html, 'Microphone and speakers')).toBe(true)
  expect(html).toContain('aria-haspopup="dialog"')
  expect(html).toContain('aria-expanded="false"')
  expect(html).toContain('data-long-press')
  const buttons = [...html.matchAll(/<button\b[^>]*>/g)]
  expect(buttons[0][0]).toContain('disabled')
  expect(buttons[1][0]).not.toContain(' disabled=""')
})
