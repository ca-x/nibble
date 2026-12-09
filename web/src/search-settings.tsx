import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { Switch } from '@cloudflare/kumo/components/switch'
import { Download, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'
import type { FormEvent } from 'react'
import { api } from './api'
import type { SearchModelStatus, SearchSettings } from './api'
import { usePreferences } from './preferences'
import { ConfirmDialog, ErrorNote, Loading, Notice, useResource } from './ui'
import type { ConfirmAction } from './ui'

function size(bytes: number) {
  return bytes >= 1024 ** 3 ? `${(bytes / 1024 ** 3).toFixed(1)} GiB` : `${Math.round(bytes / 1024 ** 2)} MiB`
}

export function SearchSettingsPanel() {
  const { t } = usePreferences()
  const settings = useResource<SearchSettings>('/admin/search')
  const [saved, setSaved] = useState(false)
  const downloading = settings.data?.download?.state === 'downloading'
  const { refresh } = settings
  useEffect(() => {
    if (!downloading) return
    const timer = window.setInterval(refresh, 2000)
    return () => window.clearInterval(timer)
  }, [downloading, refresh])
  return <div>
    {settings.error != null && <ErrorNote error={settings.error} retry={settings.refresh} />}
    {saved && <Notice close={() => setSaved(false)}>{t('saved')}</Notice>}
    {settings.loading && !settings.data && <Loading />}
    {settings.data && <SearchForm key={settings.data.revision} settings={settings.data} update={value => settings.setData(value)} saved={() => setSaved(true)} unsaved={() => setSaved(false)} />}
  </div>
}

function SearchForm({ settings, update, saved, unsaved }: { settings: SearchSettings; update: (value: SearchSettings) => void; saved: () => void; unsaved: () => void }) {
  const { t } = usePreferences()
  const [backend, setBackend] = useState(settings.backend)
  const [ollamaUrl, setOllamaUrl] = useState(settings.ollama_url ?? '')
  const [ollamaModel, setOllamaModel] = useState(settings.ollama_model ?? '')
  const [localModel, setLocalModel] = useState(settings.local_model)
  const [source, setSource] = useState(settings.model_source)
  const [embedPrivate, setEmbedPrivate] = useState(settings.embed_private)
  const [aiModel, setAiModel] = useState(settings.ai_model ?? '')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const disabled = busy || settings.managed

  async function save(event: FormEvent) {
    event.preventDefault()
    if (busy) return
    setBusy(true)
    setError(undefined)
    unsaved()
    try {
      update(await api<SearchSettings>('/admin/search', { method: 'PUT', body: {
        backend, ollama_url: ollamaUrl, ollama_model: ollamaModel, local_model: localModel,
        model_source: source, embed_private: embedPrivate, ai_model: aiModel, revision: settings.revision,
      } }))
      saved()
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  function remove(model: SearchModelStatus) {
    setConfirm({
      title: t('deleteModelQuestion'), body: `${model.label} · ${size(model.downloaded_bytes)}. ${t('deleteModelHint')}`,
      label: t('delete'), destroy: true,
      action: async () => { update(await api<SearchSettings>(`/admin/search/models/${model.id}`, { method: 'DELETE' })) },
    })
  }

  async function install(model: SearchModelStatus) {
    setBusy(true)
    setError(undefined)
    unsaved()
    try {
      update(await api<SearchSettings>('/admin/search/model/install', { method: 'POST', body: {
        backend, local_model: model.id, model_source: source,
      } }))
      saved()
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  const download = settings.download
  return <form className="setting-group setting-form" aria-labelledby="search-settings-title" aria-busy={busy} onSubmit={event => void save(event)}>
    <h3 id="search-settings-title">{t('semanticSearch')}</h3>
    {settings.managed && <p className="quiet">{t('searchManaged')}</p>}
    <label className="setting-row"><span><strong>{t('searchBackend')}</strong><small>{t('searchBackendHint')}</small></span>
      <select value={backend} disabled={disabled} onChange={event => setBackend(event.target.value as SearchSettings['backend'])}>
        <option value="auto">{t('searchAuto')}</option>
        <option value="local">{t('searchLocal')}</option>
        <option value="ollama">Ollama</option>
        <option value="provider">{t('searchProvider')}</option>
        <option value="off">{t('searchOff')}</option>
      </select>
    </label>
    {backend === 'ollama' && <>
      <label className="setting-row"><span><strong>{t('ollamaUrl')}</strong></span><Input value={ollamaUrl} disabled={disabled} placeholder="http://127.0.0.1:11434" onChange={event => setOllamaUrl(event.target.value)} /></label>
      <label className="setting-row"><span><strong>{t('ollamaModel')}</strong></span><Input value={ollamaModel} disabled={disabled} placeholder="bge-m3" onChange={event => setOllamaModel(event.target.value)} /></label>
    </>}
    {backend === 'local' && <>
      <label className="setting-row"><span><strong>{t('localModel')}</strong></span>
        <select value={localModel} disabled={disabled} onChange={event => setLocalModel(event.target.value as SearchSettings['local_model'])}>
          {settings.models.map(model => <option key={model.id} value={model.id}>{model.label} · {size(model.total_bytes)}</option>)}
        </select>
      </label>
      <label className="setting-row"><span><strong>{t('modelSource')}</strong></span>
        <select value={source} disabled={disabled} onChange={event => setSource(event.target.value as SearchSettings['model_source'])}>
          <option value="huggingface">Hugging Face</option>
          <option value="modelscope">ModelScope</option>
        </select>
      </label>
    </>}
    {backend === 'provider' && <>
      <label className="setting-row"><span><strong>{t('aiProvider')}</strong><small>{t('searchProviderHint')}</small></span>
        <Input value={settings.ai_provider ?? t('aiNone')} disabled readOnly /></label>
      <label className="setting-row"><span><strong>{t('searchEmbeddingModel')}</strong></span>
        <Input value={aiModel} disabled={disabled} placeholder="text-embedding-3-small" onChange={event => setAiModel(event.target.value)} /></label>
    </>}
    <label className="setting-row"><span><strong>{t('embedPrivate')}</strong><small>{t('embedPrivateHint')}</small></span><Switch className="setting-switch" aria-label={t('embedPrivate')} checked={embedPrivate} disabled={disabled} onCheckedChange={setEmbedPrivate} /></label>
    <div className="quiet" role="status" aria-live="polite" style={{ minHeight: '1.5em' }}>
      {download?.state === 'downloading' && <>{t('modelDownloading')} {size(download.downloaded)}</>}
    </div>
    {download?.state === 'error' && <p className="quiet" role="alert">{t('modelDownloadFailed')} {download.error}</p>}
    <ul className="setting-list" aria-label={t('localModel')}>
      {settings.models.map(model => <li key={model.id}><div><strong>{model.label}</strong><small>{model.installed ? t('modelInstalled') : `${size(model.downloaded_bytes)} / ${size(model.total_bytes)}`}</small></div>
        {!model.installed && <Button className="button" type="button" disabled={disabled || downloading(settings, model)} onClick={() => void install(model)}><Download size={16} aria-hidden="true" />{t('downloadModel')}</Button>}
        {model.downloaded_bytes > 0 && <Button variant="secondary-destructive" className="button danger-text" type="button" disabled={busy || downloading(settings, model)} onClick={() => remove(model)}><Trash2 size={16} aria-hidden="true" />{t('delete')}</Button>}
      </li>)}
    </ul>
    {error != null && <ErrorNote error={error} />}
    <div className="cluster"><Button className="button" type="submit" disabled={disabled}>{busy ? t('saving') : t('save')}</Button></div>
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} />
  </form>
}

function downloading(settings: SearchSettings, model: SearchModelStatus) {
  return settings.download?.state === 'downloading' && !model.installed
}
