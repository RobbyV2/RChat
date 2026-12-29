'use client'

import {
  CHANNEL_TYPING,
  GAPS,
  GAP_PX,
  GIF_MODE_CHOICES,
  PICKER_CHOICES,
  SATURATION,
  TEXT,
  ZOOM,
  percent,
  type MessageLook,
} from '../lib/display'
import { useStore } from '../lib/store'
import { useDisplay, useMessageLook } from '../lib/display_store'
import { notAName, personCalled } from '../lib/names'
import { shortcutLabel } from '../lib/shortcuts'
import { Button, Slider, SwitchRow } from './controls'
import { COMPACT_TIME, compactTimeCls, groupPadCls, gutterCls } from './grouped_row'
import { Row, Stack, Surface } from './layout'
import { Name } from './name'
import { PageGroups, PageRow } from './settings_page'
import { Choice, SettingNotes } from './settings_fields'
import { useMotionAllowed } from '../lib/motion/use_motion'
import { TranscriptionSettings } from './transcription'
import { ManageMyGifs } from './gif_library'

interface Sample {
  who: string
  initial: string
  time: string
  text: string
  link?: string
}

const SAMPLES: Sample[][] = [
  [
    { who: 'Robin', initial: 'R', time: '9:41', text: 'Are we still on for tonight?' },
    { who: 'Robin', initial: 'R', time: '9:41', text: 'The notes are at ', link: 'example.com' },
  ],
  [{ who: 'Sam', initial: 'S', time: '9:43', text: 'Yes, see you at eight.' }],
]

function Disc({ initial, size }: { initial: string; size: number }) {
  return (
    <span
      aria-hidden
      style={{ width: size, height: size }}
      className="flex shrink-0 items-center justify-center rounded-full bg-tertiary-container text-xs font-medium text-on-tertiary-container"
    >
      {initial}
    </span>
  )
}

function SampleText({ sample }: { sample: Sample }) {
  return (
    <p className="md-p min-w-0 text-message wrap-anywhere">
      {sample.text}
      {sample.link && (
        <a
          href="#"
          data-message-link
          tabIndex={-1}
          onClick={e => e.preventDefault()}
          className="text-primary hover:underline"
        >
          {sample.link}
        </a>
      )}
    </p>
  )
}

// One sample message, drawn with the message rows' own spacing, text and layout.
function SampleRow({
  sample,
  first,
  last,
  look,
}: {
  sample: Sample
  first: boolean
  last: boolean
  look: MessageLook
}) {
  const name = (
    <Name
      of={personCalled(sample.who)}
      look="min-w-0 text-sm font-medium wrap-anywhere text-on-surface"
    />
  )
  if (look.compact)
    return (
      <div className={groupPadCls(first, last)}>
        <Row gap="sm" align="start" wrap lineGap="none">
          <span className={`${compactTimeCls} @max-xs:min-w-0`}>{sample.time}</span>
          <Row gap="sm" look="msg-first-line">
            {look.avatar !== null && <Disc initial={sample.initial} size={look.avatar} />}
            {name}
          </Row>
          <Stack gap="none" place="grow basis-24">
            <SampleText sample={sample} />
          </Stack>
        </Row>
      </div>
    )
  const size = look.avatar ?? COMPACT_TIME
  return (
    <div className={groupPadCls(first, last)}>
      <Row gap="md" align="start">
        <span aria-hidden className={gutterCls} style={{ width: size }}>
          {first && <Disc initial={sample.initial} size={size} />}
        </span>
        <Stack gap="none" place="min-w-0 flex-1">
          {first && (
            <Row gap="sm" lineGap="3xs" wrap look="wrap-anywhere">
              {name}
              <span className="text-xs text-on-surface-variant">Today at {sample.time}</span>
            </Row>
          )}
          <SampleText sample={sample} />
        </Stack>
      </Row>
    </div>
  )
}

function DisplayPreview() {
  const look = useMessageLook()
  return (
    <Surface
      pad="none"
      tone="plain"
      radius="lg"
      border
      aria-label="Preview"
      role="group"
      look="@container"
    >
      {SAMPLES.map((group, g) =>
        group.map((sample, i) => (
          <SampleRow
            key={`${g}-${i}`}
            sample={sample}
            first={i === 0}
            last={i === group.length - 1}
            look={look}
          />
        ))
      )}
    </Surface>
  )
}

const zoomHint = () =>
  `${shortcutLabel('Mod+=')} and ${shortcutLabel('Mod+-')} zoom, ${shortcutLabel('Mod+0')} resets.`

// This device's Display settings, the same for every account on it.
export function DisplaySection() {
  const d = useDisplay(s => s.display)
  const change = useDisplay(s => s.change)
  const gap = GAPS.indexOf(d.gap)
  return (
    <Stack as="section" gap="lg">
      <PageRow id="user_display_preview">
        <SettingNotes>
          <DisplayPreview />
          <p className="text-xs text-on-surface-variant">
            These settings are kept on this device for every account on it.
          </p>
        </SettingNotes>
      </PageRow>
      <PageRow id="user_display_zoom">
        <SettingNotes>
          <Slider
            label="Zoom"
            shown={percent(d.zoom)}
            hint={notAName(zoomHint())}
            min={ZOOM.min}
            max={ZOOM.max}
            step={ZOOM.step}
            value={d.zoom}
            onChange={zoom => change({ zoom })}
          />
          <Row gap="sm">
            <Button
              size="sm"
              variant="tonal"
              disabled={d.zoom === ZOOM.initial}
              onClick={() => change({ zoom: ZOOM.initial })}
            >
              Reset zoom
            </Button>
          </Row>
        </SettingNotes>
      </PageRow>
      <PageRow id="user_display_text">
        <SettingNotes>
          <Slider
            label="Message text"
            shown={`${d.text} px`}
            min={TEXT.min}
            max={TEXT.max}
            step={TEXT.step}
            value={d.text}
            onChange={text => change({ text })}
          />
        </SettingNotes>
      </PageRow>
      <PageRow id="user_display_spacing">
        <SettingNotes>
          <Slider
            label="Space between message groups"
            shown={`${GAP_PX[d.gap]} px`}
            min={0}
            max={GAPS.length - 1}
            step={1}
            value={gap}
            onChange={i => change({ gap: GAPS[i] })}
          />
        </SettingNotes>
      </PageRow>
      <PageRow id="user_display_compact">
        <Stack gap="none">
          <SwitchRow
            label="Compact messages"
            hint="The time and name sit on the line of every message."
            checked={d.compact}
            onClick={() => change({ compact: !d.compact })}
          />
          <SwitchRow
            label="Pictures in compact messages"
            checked={d.compactAvatars}
            disabled={!d.compact}
            onClick={() => change({ compactAvatars: !d.compactAvatars })}
          />
        </Stack>
      </PageRow>
      <PageRow id="user_display_links">
        <SwitchRow
          label="Underline links"
          hint="Off underlines links in messages only while pointed at."
          checked={d.underline}
          onClick={() => change({ underline: !d.underline })}
        />
      </PageRow>
      <PageRow id="user_display_toolbar">
        <PageGroups
          groups={[
            {
              label: 'Message toolbar',
              body: (
                <>
                  <SwitchRow
                    label="Show quick reactions"
                    checked={d.toolbarReactions}
                    disabled={d.toolbarMoreOnly}
                    onClick={() => change({ toolbarReactions: !d.toolbarReactions })}
                  />
                  <SwitchRow
                    label="Show only the More button"
                    hint="Hold Shift over a message to show every action."
                    checked={d.toolbarMoreOnly}
                    onClick={() => change({ toolbarMoreOnly: !d.toolbarMoreOnly })}
                  />
                  <SwitchRow
                    label="Double-click a message to reply"
                    hint="Your own messages open for editing instead."
                    checked={d.doubleClick}
                    onClick={() => change({ doubleClick: !d.doubleClick })}
                  />
                </>
              ),
            },
          ]}
        />
      </PageRow>
      <PageRow id="user_captions">
        <TranscriptionSettings />
      </PageRow>
      <PageRow id="user_display_announce">
        <SwitchRow
          label="Announce new messages"
          hint="Screen readers read new messages from others while you're at the newest message."
          checked={d.announce}
          onClick={() => change({ announce: !d.announce })}
        />
      </PageRow>
      <PageRow id="user_display_composer">
        <PageGroups
          groups={[
            {
              label: 'Message box buttons',
              body: (
                <>
                  <SettingNotes>
                    <Choice
                      label="Emoji and GIF button"
                      value={d.picker}
                      options={PICKER_CHOICES}
                      onChange={picker => change({ picker })}
                    />
                    <p className="text-sm text-on-surface-variant">
                      Auto opens GIFs in an empty message and emoji while you write.
                    </p>
                    <ManageMyGifs />
                  </SettingNotes>
                  <SwitchRow
                    label="Show Send button"
                    hint="Press Enter to send. Use the calendar beside Send to schedule a message where available."
                    checked={d.sendButton}
                    onClick={() => change({ sendButton: !d.sendButton })}
                  />
                </>
              ),
            },
          ]}
        />
      </PageRow>
      <PageRow id="user_display_channel_typing">
        <Choice
          label="Typing in the channel list"
          value={d.channelTyping}
          options={CHANNEL_TYPING}
          onChange={channelTyping => change({ channelTyping })}
        />
      </PageRow>
      <PageRow id="user_display_muted_unread">
        <SwitchRow
          label="Show unread on muted channels, faded"
          checked={d.mutedUnread}
          onClick={() => change({ mutedUnread: !d.mutedUnread })}
        />
      </PageRow>
      <PageRow id="user_display_saturation">
        <SettingNotes>
          <Slider
            label="Saturation"
            shown={percent(d.saturation)}
            hint="Lower makes the app's colors grayer. Error colors stay."
            min={SATURATION.min}
            max={SATURATION.max}
            step={SATURATION.step}
            value={d.saturation}
            onChange={saturation => change({ saturation })}
          />
        </SettingNotes>
      </PageRow>
      <PageRow id="user_display_gifs">
        <GifChoice />
      </PageRow>
    </Stack>
  )
}

function GifChoice() {
  const mode = useDisplay(s => s.display.gifs)
  const change = useDisplay(s => s.change)
  const full = useMotionAllowed() === 'full'
  const anim = useStore(s => s.anim)
  const setAnim = useStore(s => s.setAnim)
  const autoplay = anim.autoplayGifs !== false
  return (
    <Stack gap="sm">
      <SwitchRow
        label="Autoplay GIFs"
        checked={autoplay}
        onClick={() => setAnim({ ...anim, autoplayGifs: !autoplay })}
      />
      <Choice
        label="GIFs while motion is reduced"
        value={mode}
        options={GIF_MODE_CHOICES}
        onChange={gifs => change({ gifs })}
        note={
          full
            ? 'Motion is not reduced now. Change Motion under Animations or in your device settings.'
            : 'GIFs in messages and the GIF picker. An opened GIF always plays.'
        }
      />
    </Stack>
  )
}
