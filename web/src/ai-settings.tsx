import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { Switch } from '@cloudflare/kumo/components/switch'
import { RefreshCw } from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { api } from './api'
import type { AiModelList, AiSettings } from './api'
import { usePreferences } from './preferences'
import { ErrorNote, Loading, Notice, useResource } from './ui'

function sameModel(left: string, right: string) {
  return left.trim().toLowerCase() === right.trim().toLowerCase()
}

function sameTarget(provider: string, baseUrl: string, settings: AiSettings) {
  return provider === (settings.provider ?? '') && baseUrl.trim() === (settings.base_url ?? '')
}

export function AiSettingsPanel({ refreshSession }: { refreshSession: () => void }) {
  const { t } = usePreferences()
  const settings = useResource<AiSettings>('/admin/ai')
  const [saved, setSaved] = useState(false)
  return <div>
    {settings.error != null && <ErrorNote error={settings.error} retry={settings.refresh} />}
    {saved && <Notice close={() => setSaved(false)}>{t('saved')}</Notice>}
    {settings.loading && !settings.data && <Loading />}
    {settings.data && <AiForm key={settings.data.revision} settings={settings.data}
      update={value => { settings.setData(value); setSaved(true); refreshSession() }} unsaved={() => setSaved(false)} />}
  </div>
}

function AiForm({ settings, update, unsaved }: { settings: AiSettings; update: (value: AiSettings) => void; unsaved: () => void }) {
  const { t } = usePreferences()
  const [provider, setProvider] = useState(settings.provider ?? '')
  const [baseUrl, setBaseUrl] = useState(settings.base_url ?? '')
  const [apiKey, setApiKey] = useState('')
  const [clearKey, setClearKey] = useState(false)
  const [model, setModel] = useState(settings.model ?? '')
  const [models, setModels] = useState<string[]>([])
  const [loadingModels, setLoadingModels] = useState(false)
  const [modelError, setModelError] = useState<unknown>()
  const [listed, setListed] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  const fetchId = useRef(0)
  const option = settings.providers.find(entry => entry.id === provider)
  const needsKey = option?.requires_key !== false
  const unchanged = sameTarget(provider, baseUrl, settings)
  // The list is fetched with the stored key and address, so a key that is typed
  // but not saved, marked for removal, or stored for another target cannot
  // describe what the form is about to save.
  const blocked = needsKey && (apiKey.trim() !== '' || clearKey || !(settings.has_key && unchanged))
  const fetchModels = useCallback(async (signal?: AbortSignal) => {
    if (!provider) return
    const id = ++fetchId.current
    setLoadingModels(true)
    setModelError(undefined)
    try {
      const query = new URLSearchParams({ provider, base_url: baseUrl.trim() })
      const listed = await api<AiModelList>(`/admin/ai/models?${query.toString()}`, { signal })
      if (id !== fetchId.current) return
      setModels(listed.models.map(entry => entry.id))
      setListed(true)
    } catch (failure) {
      if (id !== fetchId.current) return
      setModels([])
      setListed(false)
      setModelError(failure)
    } finally {
      if (id === fetchId.current) setLoadingModels(false)
    }
  }, [provider, baseUrl])

  useEffect(() => {
    setModels([])
    setListed(false)
    setModelError(undefined)
    fetchId.current += 1
    if (!provider || blocked) return
    const controller = new AbortController()
    const timer = window.setTimeout(() => { void fetchModels(controller.signal) }, 400)
    return () => { window.clearTimeout(timer); controller.abort() }
  }, [provider, baseUrl, blocked, fetchModels])

  // Offer the first listed model when the saved one is empty.
  useEffect(() => {
    if (listed && !model && models.length) setModel(models[0])
  }, [listed, model, models])

  // A list fetched before the form's own changes describes a different target.
  const usable = listed && unchanged
  const choices = model && !models.some(entry => sameModel(entry, model)) ? [model, ...models] : models

  async function save(event: FormEvent) {
    event.preventDefault()
    if (busy) return
    setBusy(true)
    setError(undefined)
    unsaved()
    try {
      update(await api<AiSettings>('/admin/ai', { method: 'PUT', body: {
        provider: provider || null, base_url: baseUrl || null, api_key: apiKey || null, clear_key: clearKey, model: model.trim() || null, revision: settings.revision,
      } }))
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  return <form className="setting-group setting-form" aria-labelledby="ai-settings-title" aria-busy={busy} onSubmit={event => void save(event)}>
    <h3 id="ai-settings-title">{t('aiSettings')}</h3>
    <label className="setting-row"><span><strong>{t('aiProvider')}</strong><small>{t('aiProviderHint')}</small></span>
      <select value={provider} disabled={busy} onChange={event => setProvider(event.target.value)}>
        <option value="">{t('aiNone')}</option>
        {settings.providers.map(entry => <option key={entry.id} value={entry.id}>{entry.id}</option>)}
      </select>
    </label>
    {provider && <>
      <label className="setting-row"><span><strong>{t('aiBaseUrl')}</strong><small>{t('aiBaseUrlHint')}</small></span>
        <Input value={baseUrl} disabled={busy} placeholder="https://" onChange={event => setBaseUrl(event.target.value)} /></label>
      {option?.requires_key === false
        ? <p className="quiet">{t('aiApiKeyNotNeeded')}</p>
        : <label className="setting-row"><span><strong>{t('aiApiKey')}</strong>{settings.has_key && unchanged && <small>{t('aiApiKeySaved')}</small>}</span>
          <Input type="password" autoComplete="off" value={apiKey} disabled={busy} onChange={event => setApiKey(event.target.value)} /></label>}
      {settings.has_key && unchanged && <label className="setting-row"><span><strong>{t('aiClearKey')}</strong></span>
        <Switch className="setting-switch" aria-label={t('aiClearKey')} checked={clearKey} disabled={busy} onCheckedChange={setClearKey} /></label>}
      <label className="setting-row"><span><strong>{t('aiModel')}</strong><small>{t('aiModelHint')}</small></span>
        <span className="cluster">
          {usable && choices.length > 0 && <select value={model} disabled={busy} aria-label={t('aiModel')} onChange={event => setModel(event.target.value)}>
            <option value="">{t('aiModelUnset')}</option>
            {choices.map(entry => <option key={entry} value={entry}>{entry}</option>)}
          </select>}
          <Input value={model} disabled={busy} placeholder={t('aiModelManual')} aria-label={t('aiModel')} onChange={event => setModel(event.target.value)} />
          <Button type="button" className="button" variant="secondary" disabled={busy || loadingModels || blocked} title={blocked ? t('aiModelKeyFirst') : undefined} onClick={() => void fetchModels()}>
            <RefreshCw size={15} aria-hidden="true" />{loadingModels ? t('aiModelFetching') : t('aiModelFetch')}
          </Button>
        </span>
      </label>
      <p className="quiet" role="status" aria-live="polite">
        {blocked ? t('aiModelKeyFirst') : loadingModels ? t('aiModelFetching') : usable ? (models.length ? `${t('aiModelListed')} ${models.length}` : t('aiModelEmpty')) : ''}
      </p>
      {modelError != null && <ErrorNote error={modelError} retry={() => void fetchModels()} />}
    </>}
    {error != null && <ErrorNote error={error} />}
    <div className="cluster"><Button className="button" type="submit" disabled={busy}>{busy ? t('saving') : t('save')}</Button></div>
  </form>
}
