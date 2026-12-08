import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { Switch } from '@cloudflare/kumo/components/switch'
import { useState } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { useSearchParams } from 'react-router-dom'
import { api } from './api'
import type { Plugin } from './api'
import { GitLabSettings } from './gitlab-settings'
import { usePreferences } from './preferences'
import type { Message } from './preferences'
import { ConfirmDialog, ErrorNote, Loading, Notice, useResource } from './ui'
import type { ConfirmAction } from './ui'

const categories = { sync: 'sync', formatting: 'formattingPlugins', ai: 'aiPlugins' } as const
const pluginInfo = new Map<string, { label: Message; description: Message; toggleHelp: Message; uninstallHelp?: Message }>([
  ['github-gist', { label: 'github', description: 'githubPluginSummary', toggleHelp: 'enablePluginHelp' }],
  ['gitlab-snippets', { label: 'gitlab', description: 'gitlabPluginSummary', toggleHelp: 'gitlabEnableHelp' }],
  ['mcp', { label: 'mcpServer', description: 'mcpServerSummary', toggleHelp: 'mcpServerEnableHelp', uninstallHelp: 'mcpServerUninstallHelp' }],
])

export function PluginSettings({ enabled, admin, refresh, github }: { enabled: string[]; admin: boolean; refresh: () => void; github: ReactNode }) {
  const { t } = usePreferences()
  const [query, updateQuery] = useSearchParams()
  const items = useResource<Plugin[]>(admin ? '/admin/plugins' : null)
  const pages: { id: string; label: Message; panel: ReactNode }[] = [
    { id: 'github-gist', label: 'github', panel: github },
    { id: 'gitlab-snippets', label: 'gitlab', panel: <GitLabSettings /> },
  ]
  const available = pages.filter(page => enabled.includes(page.id))
  if (admin) {
    const plugins = items.data ?? []
    const published = (current: Plugin) => {
      items.setData(plugins.map(item => item.id === current.id ? current : item))
      items.refresh()
      refresh()
    }
    available.unshift(
      { id: 'install', label: 'installPlugins', panel: <PluginCatalog plugins={plugins} published={published} openManage={() => updateQuery({ tab: 'manage' })} /> },
      { id: 'manage', label: 'managePlugins', panel: <ManagePlugins plugins={plugins.filter(plugin => plugin.installed)} published={published} openCatalog={() => updateQuery({ tab: 'install' })} /> },
    )
  }
  const selected = available.find(page => page.id === query.get('tab')) ?? available[0]
  return <>
    <h2>{t('plugins')}</h2>
    <nav className="detail-tabs" aria-label={t('plugins')}>
      {available.map(page => <button key={page.id} className={page === selected ? 'active' : undefined} type="button" aria-current={page === selected ? 'page' : undefined} onClick={() => updateQuery({ tab: page.id })}>{t(page.label)}</button>)}
    </nav>
    {items.error != null && <ErrorNote error={items.error} retry={items.refresh} />}
    {items.loading && !items.data && <Loading />}
    {selected && (!(selected.id === 'manage' || selected.id === 'install') || items.data) && <div className="plugin-pane" key={selected.id}>{selected.panel}</div>}
  </>
}

function PluginCatalog({ plugins, published, openManage }: { plugins: Plugin[]; published: (plugin: Plugin) => void; openManage: () => void }) {
  const { t } = usePreferences()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()

  async function install(id: string) {
    setBusy(true)
    setError(undefined)
    try {
      published(await api<Plugin>(`/admin/plugins/${encodeURIComponent(id)}`, { method: 'PUT', body: { action: 'install' } }))
      openManage()
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  return <>
    {error != null && <ErrorNote error={error} />}
    {(Object.entries(categories) as [Plugin['category'], Message][]).map(([category, label]) => {
      const group = plugins.filter(plugin => plugin.category === category)
      if (!group.length) return null
      return <section className="plugin-category" key={category} aria-labelledby={`plugins-${category}`}>
        <h3 id={`plugins-${category}`}>{t(label)}</h3>
        {group.map(plugin => {
          const info = pluginInfo.get(plugin.id)
          return info && <div key={plugin.id} className="setting-group setting-row">
            <span><strong>{t(info.label)}</strong><small>{t(info.description)}</small><small>{t('version')} {plugin.version}</small></span>
            <Button type="button" className="button" variant={plugin.installed ? 'secondary' : 'primary'} disabled={busy} onClick={() => plugin.installed ? openManage() : void install(plugin.id)}>{t(plugin.installed ? 'managePlugins' : 'installPlugin')}</Button>
          </div>
        })}
      </section>
    })}
  </>
}

function ManagePlugins({ plugins, published, openCatalog }: { plugins: Plugin[]; published: (plugin: Plugin) => void; openCatalog: () => void }) {
  const { t } = usePreferences()
  if (!plugins.length) return <p className="cluster">{t('noPluginsInstalled')} <Button type="button" className="button" onClick={openCatalog}>{t('installPlugins')}</Button></p>
  return <>{plugins.map(plugin => <ManagePlugin key={plugin.id} plugin={plugin} published={published} />)}</>
}

function ManagePlugin({ plugin, published }: { plugin: Plugin; published: (plugin: Plugin) => void }) {
  const { t } = usePreferences()
  const [clientId, setClientId] = useState(plugin.client_id ?? '')
  const [enabled, setEnabled] = useState(plugin.enabled)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  const [saved, setSaved] = useState(false)
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const info = pluginInfo.get(plugin.id)
  if (!info) return null
  const path = `/admin/plugins/${encodeURIComponent(plugin.id)}`
  const isGitHub = plugin.id === 'github-gist'

  async function save(event: FormEvent) {
    event.preventDefault()
    setBusy(true)
    setError(undefined)
    setSaved(false)
    try {
      const saved = await api<Plugin>(path, { method: 'PUT', body: { action: 'configure', enabled, client_id: isGitHub && !plugin.managed ? clientId : undefined } })
      setClientId(saved.client_id ?? '')
      setEnabled(saved.enabled)
      published(saved)
      setSaved(true)
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  return <><form className="setting-group setting-form" onSubmit={event => void save(event)}>
    <div><h3>{t(info.label)}</h3><p className="quiet">{t('version')} {plugin.version}</p></div>
    {isGitHub
      ? <label className="field"><span>{t('githubClientId')}</span><Input value={clientId} onChange={event => setClientId(event.target.value)} readOnly={plugin.managed} required={enabled} maxLength={128} pattern="[a-zA-Z0-9_\-]+" autoComplete="off" spellCheck={false} aria-describedby="github-client-id-help" /><small id="github-client-id-help">{plugin.managed ? t('pluginManaged') : <>{t('githubClientHelp')} <a href="https://github.com/settings/developers" target="_blank" rel="noreferrer">{t('githubApps')}</a></>}</small></label>
      : plugin.id === 'mcp'
        ? <div className="field"><Input label={t('mcpServerEndpoint')} description={t('mcpServerEndpointHelp')} value={plugin.endpoint ?? ''} readOnly /></div>
        : <div className="field"><Input label={t('gitlabServer')} description={t('gitlabServerHelp')} value={plugin.base_url ?? ''} readOnly /></div>}
    <label className="setting-row plugin-toggle"><span><strong>{t('enablePlugin')}</strong><small>{t(info.toggleHelp)}</small></span><Switch className="setting-switch" aria-label={t('enablePlugin')} checked={enabled} onCheckedChange={setEnabled} /></label>
    {error != null && <ErrorNote error={error} />}
    {saved && <Notice close={() => setSaved(false)}>{t('saved')}</Notice>}
    <div className="cluster">
      <Button type="submit" className="button" variant="primary" disabled={busy}>{t('save')}</Button>
      <Button type="button" className="button" variant="secondary-destructive" disabled={busy} onClick={() => setConfirm({
        title: t('uninstallPluginQuestion'), body: t(info.uninstallHelp ?? 'uninstallPluginHelp'), label: t('uninstallPlugin'), destroy: true,
        action: async () => published(await api<Plugin>(path, { method: 'PUT', body: { action: 'uninstall' } })),
      })}>{t('uninstallPlugin')}</Button>
    </div>
  </form><ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} /></>
}
