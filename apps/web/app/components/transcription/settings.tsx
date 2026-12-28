'use client'

import { useLayoutEffect, useRef, useState } from 'react'
import { Download, Trash2 } from 'lucide-react'
import {
  downloadModel,
  LOCAL_MODELS,
  removeModel,
  spokenLanguages,
  transcriptionEndpoint,
  type Options,
  type Plan,
} from '../../lib/transcription'
import { Button, Select, TextField } from '../controls'
import { Covered } from '../covered'
import { Row } from '../layout'
import { Choice, SettingNotes, SettingSwitch } from '../settings_fields'
import { FieldError, Note, sectionCls } from '../ui'
import { DownloadNote, languageName, modelName, Progress, useInstalled, useOptions } from './model'

const languages = spokenLanguages
  .map(code => ({ code, name: languageName(code) }))
  .sort((a, b) => a.name.localeCompare(b.name))

interface Props {
  options: Options
  plan: Plan
}

function LocalSettings({ options, plan }: Props) {
  const { model, automatic } = plan.prefs
  const ready = useInstalled(model)
  const current = useRef<AbortController | null>(null)
  const [busy, setBusy] = useState<'downloading' | 'removing' | null>(null)
  const [progress, setProgress] = useState<number>()
  const [error, setError] = useState<string | null>(null)
  useLayoutEffect(() => {
    setError(null)
    setBusy(null)
    return () => {
      current.current?.abort()
      current.current = null
    }
  }, [plan])

  const change = async () => {
    if (current.current || ready === null || plan.signal.aborted) return
    const job = new AbortController()
    current.current = job
    const signal = AbortSignal.any([plan.signal, job.signal])
    setError(null)
    setProgress(undefined)
    setBusy(ready ? 'removing' : 'downloading')
    try {
      if (ready) {
        await removeModel(model)
        if (signal.aborted) return
        options.approvedModel = ''
        if (automatic) options.save({ automatic: false })
      } else {
        await downloadModel(model, signal, n => !signal.aborted && setProgress(n))
        if (!signal.aborted) options.approvedModel = model
      }
    } catch (e) {
      if (!signal.aborted) setError(e instanceof Error ? e.message : 'Couldn’t update this model.')
    } finally {
      if (current.current === job) {
        current.current = null
        setBusy(null)
      }
    }
  }

  return (
    <>
      <SettingNotes>
        <Select
          label="Whisper model"
          value={model}
          disabled={!!busy}
          onChange={e => options.save({ model: e.target.value })}
        >
          {LOCAL_MODELS.map(m => (
            <option key={m.id} value={m.id}>
              {modelName(m.id, true)}
            </option>
          ))}
        </Select>
        <Note>
          Smaller models run faster. Larger ones may be more accurate and need more memory. Audio
          stays on this device.
        </Note>
        {!ready && <DownloadNote />}
        {busy === 'downloading' ? (
          <>
            <Progress label="Downloading Whisper…" fraction={progress} />
            <Row gap="sm">
              <Button onClick={() => current.current?.abort()}>Cancel download</Button>
            </Row>
          </>
        ) : (
          <Row gap="sm" wrap>
            <span role="status" className="text-xs text-on-surface-variant">
              {ready === null
                ? 'Checking storage…'
                : ready
                  ? 'Ready on this device'
                  : 'Download before first use'}
            </span>
            <Button
              icon={ready ? Trash2 : Download}
              variant={ready ? 'text' : 'tonal'}
              busy={!!busy}
              disabled={ready === null}
              onClick={change}
            >
              {ready ? 'Remove model' : 'Download model'}
            </Button>
          </Row>
        )}
        <FieldError message={error} />
      </SettingNotes>
      <SettingSwitch
        label="Start live captions automatically"
        hint="Use the downloaded model for calls and stages. You can stop captions at any time."
        value={automatic}
        disabled={!!busy || (!automatic && !ready)}
        onChange={automatic => options.save({ automatic })}
      />
    </>
  )
}

function EndpointSettings({ options, plan }: Props) {
  const [url, setUrl] = useState(plan.prefs.endpoint)
  const [model, setModel] = useState(plan.prefs.endpointModel)
  const [message, setMessage] = useState('')
  const key = useRef<HTMLInputElement>(null)
  const endpoint = transcriptionEndpoint(url)
  const same = endpoint === plan.prefs.endpoint
  const invalidModel = !model.trim() || /\p{C}/u.test(model.trim())
  const save = () => {
    if (!endpoint || invalidModel || !key.current) return
    const input = key.current.value.trim()
    if (!options.save({ endpoint, endpointModel: model.trim() }, input || undefined)) return
    key.current.value = ''
    setUrl(endpoint)
    setModel(model.trim())
    setMessage('Endpoint updated.')
  }
  return (
    <SettingNotes>
      <Note>
        Use an OpenAI-compatible audio transcription API. Each message or call needs your
        permission. Automatic captions are off with an API.
      </Note>
      <Covered what="address" as="div">
        <TextField
          label="Transcription endpoint"
          type="url"
          autoComplete="off"
          spellCheck={false}
          autoCapitalize="none"
          maxLength={2048}
          placeholder="https://example.com/v1/audio/transcriptions"
          value={url}
          wrong={!!url && !endpoint}
          onChange={e => {
            setUrl(e.target.value)
            if (key.current) key.current.value = ''
            setMessage('')
          }}
        />
      </Covered>
      <Note>
        Use the full HTTPS URL or HTTP on localhost. Keep credentials, query and fragment out of the
        address.
      </Note>
      <TextField
        label="API model name"
        autoComplete="off"
        autoCapitalize="none"
        spellCheck={false}
        maxLength={128}
        value={model}
        wrong={invalidModel}
        onChange={e => {
          setModel(e.target.value)
          setMessage('')
        }}
      />
      {invalidModel && <FieldError message="Enter a model name without control characters." />}
      <Covered what="secret" as="div">
        <TextField
          label="API key (optional)"
          ref={key}
          type="password"
          maxLength={4096}
          autoComplete="new-password"
          placeholder={plan.key && same ? 'Key in memory' : undefined}
          onChange={() => setMessage('')}
        />
      </Covered>
      <Note>
        RChat keeps the key in memory for this account until you sign out, reload or change
        endpoints.
      </Note>
      <Row gap="sm" wrap>
        <Button variant="tonal" onClick={save} disabled={!endpoint || invalidModel}>
          Save endpoint
        </Button>
        {plan.key && (
          <Button
            onClick={() => {
              options.save({}, '')
              if (key.current) key.current.value = ''
              setMessage('Key removed.')
            }}
          >
            Forget key
          </Button>
        )}
        <span role="status" className="text-xs">
          {message}
        </span>
      </Row>
    </SettingNotes>
  )
}

export function TranscriptionSettings() {
  const { options, plan } = useOptions()
  const { prefs } = plan
  return (
    <>
      <SettingNotes>
        <p className={sectionCls}>Transcription and live captions</p>
        <Note>
          Choose Transcribe on an audio message or turn on captions in a call or stage. RChat keeps
          the text in this view only and discards it when you close it.
        </Note>
      </SettingNotes>
      <Choice
        label="Transcribe with"
        value={prefs.provider}
        options={
          [
            { value: 'local', label: 'Whisper on this device' },
            { value: 'remote', label: 'Compatible API' },
          ] as const
        }
        onChange={provider => {
          if (provider !== prefs.provider) options.save({ provider })
        }}
      />
      {prefs.provider === 'local' ? (
        <LocalSettings options={options} plan={plan} />
      ) : (
        <EndpointSettings
          key={JSON.stringify([options.origin, options.user])}
          options={options}
          plan={plan}
        />
      )}
      <SettingNotes>
        <Select
          label="Spoken language"
          value={prefs.language || (prefs.provider === 'local' ? 'en' : '')}
          onChange={e => options.save({ language: e.target.value })}
        >
          {prefs.provider === 'remote' && <option value="">API default</option>}
          {languages.map(({ code, name }) => (
            <option key={code} value={code}>
              {name}
            </option>
          ))}
        </Select>
        {!plan.saved && (
          <FieldError message="Couldn’t save this preference. It only applies until you reload." />
        )}
      </SettingNotes>
    </>
  )
}
