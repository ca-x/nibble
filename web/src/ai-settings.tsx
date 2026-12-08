import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { Switch } from '@cloudflare/kumo/components/switch'
import { useState } from 'react'
import type { FormEvent } from 'react'
import { api } from './api'
import type { AiSettings } from './api'
import { usePreferences } from './preferences'
import { ErrorNote, Loading, Notice, useResource } from './ui'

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
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  const option = settings.providers.find(entry => entry.id === provider)
  const sameTarget = provider === (settings.provider ?? '') && baseUrl.trim() === (settings.base_url ?? '')

  async function save(event: FormEvent) {
    event.preventDefault()
    if (busy) return
    setBusy(true)
    setError(undefined)
    unsaved()
    try {
      update(await api<AiSettings>('/admin/ai', { method: 'PUT', body: {
        provider: provider || null, base_url: baseUrl || null, api_key: apiKey || null, clear_key: clearKey, revision: settings.revision,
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
        : <label className="setting-row"><span><strong>{t('aiApiKey')}</strong>{settings.has_key && sameTarget && <small>{t('aiApiKeySaved')}</small>}</span>
          <Input type="password" autoComplete="off" value={apiKey} disabled={busy} onChange={event => setApiKey(event.target.value)} /></label>}
      {settings.has_key && sameTarget && <label className="setting-row"><span><strong>{t('aiClearKey')}</strong></span>
        <Switch className="setting-switch" aria-label={t('aiClearKey')} checked={clearKey} disabled={busy} onCheckedChange={setClearKey} /></label>}
    </>}
    {error != null && <ErrorNote error={error} />}
    <div className="cluster"><Button className="button" type="submit" disabled={busy}>{busy ? t('saving') : t('save')}</Button></div>
  </form>
}
