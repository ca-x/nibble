import { Button } from '@cloudflare/kumo/components/button'
import { Dialog } from '@cloudflare/kumo/components/dialog'
import { Input } from '@cloudflare/kumo/components/input'
import { ArrowUpRight, CloudDownload, Link2 } from 'lucide-react'
import { useState } from 'react'
import type { FormEvent } from 'react'
import { api } from './api'
import type { GitLabStatus, SyncResult } from './api'
import { usePreferences } from './preferences'
import { ConfirmDialog, ErrorNote, Loading, Notice, useResource } from './ui'
import type { ConfirmAction } from './ui'

type RunMode = 'pull' | 'push' | 'both'
type Schedule = 'manual' | RunMode
const path = '/gitlab'
const intervals = [5, 15, 30, 60, 120, 240, 1440]

function tokenPage(baseUrl: string) {
  if (!URL.canParse(baseUrl)) return undefined
  const url = new URL(baseUrl)
  if (url.protocol !== 'https:') return undefined
  url.pathname = `${url.pathname.replace(/\/$/, '')}/-/user_settings/personal_access_tokens`
  return url.href
}

export function GitLabSettings() {
  const { t, lang, time } = usePreferences()
  const { data, error: loadError, loading, refresh, setData } = useResource<GitLabStatus>(path)
  const [runMode, setRunMode] = useState<RunMode>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  const [result, setResult] = useState<SyncResult>()
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const schedule = data?.auto_pull ? (data.auto_push ? 'both' : 'pull') : data?.auto_push ? 'push' : 'manual'
  const direction = runMode ?? (schedule === 'manual' ? 'pull' : schedule)
  const tokens = data && tokenPage(data.base_url)

  async function work(run: () => Promise<void>) {
    if (busy) return
    setBusy(true)
    setError(undefined)
    try { await run() } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  function connect(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const form = event.currentTarget
    const token = String(new FormData(form).get('token') ?? '').trim()
    void work(async () => {
      setData(await api<GitLabStatus>(path, { method: 'PUT', body: { token } }))
      form.reset()
    })
  }

  function adjust(next: Schedule, interval_minutes: number) {
    void work(async () => {
      setData(await api<GitLabStatus>(path, { method: 'PATCH', body: {
        auto_pull: next === 'pull' || next === 'both', auto_push: next === 'push' || next === 'both', interval_minutes,
      } }))
    })
  }

  function disconnect() {
    setConfirm({ title: t('gitlabDisconnectQuestion'), body: t('gitlabDisconnectHelp'), label: t('disconnect'), destroy: true, action: async () => {
      await api(path, { method: 'DELETE' })
      setRunMode(undefined)
      setResult(undefined)
      refresh()
    } })
  }

  return <>
    <h2>{t('gitlab')}</h2>
    <p className="settings-description">{t('gitlabHelp')}</p>
    {loadError != null && <ErrorNote error={loadError} retry={refresh} />}
    {error != null && <ErrorNote error={error} />}
    {loading && !data && <Loading />}
    {data && !data.enabled && <Notice>{t('gitlabDisabled')}</Notice>}
    {data?.enabled && <>
      <section className="setting-group integration" aria-label={t('gitlab')}>
        <div className="integration-identity"><span className="integration-icon"><Link2 size={22} aria-hidden="true" /></span><span>
          <strong>{data.connected ? t('connected') : t('disconnected')}{data.username && ` · @${data.username}`}</strong><small>{data.base_url}</small>
        </span></div>
        {data.connected ? <Button variant="secondary-destructive" className="button" type="button" onClick={disconnect} disabled={busy}>{t('disconnect')}</Button> :
          <form className="device" onSubmit={connect}>
            <div className="field"><Input name="token" type="password" label={t('gitlabToken')} description={t('gitlabTokenHelp')} required maxLength={512} autoComplete="off" spellCheck={false} /></div>
            <div className="cluster">
              <Button variant="primary" className="button" type="submit" disabled={busy}>{t('gitlabConnect')}</Button>
              {tokens && <a href={tokens} target="_blank" rel="noreferrer" className="inline-action">{t('gitlabOpenTokens')}<ArrowUpRight size={15} aria-hidden="true" /></a>}
            </div>
          </form>}
      </section>
      {data.connected && <section className="setting-group" aria-label={t('sync')}>
        <div className="setting-group-heading"><h3>{t('sync')}</h3></div>
        <label className="setting-row gitlab-schedule-mode"><span><strong>{t('syncMode')}</strong><small>{t('syncModeHelp')}</small></span><select value={schedule} disabled={busy} onChange={event => adjust(event.target.value as Schedule, data.interval_minutes)}>
          <option value="manual">{t('syncManual')}</option><option value="pull">{t('syncPull')}</option><option value="push">{t('syncPush')}</option><option value="both">{t('syncBoth')}</option>
        </select></label>
        {schedule !== 'manual' && <label className="setting-row"><span><strong>{t('interval')}</strong></span><select value={data.interval_minutes} disabled={busy} onChange={event => adjust(schedule, Number(event.target.value))}>
          {[...new Set([...intervals, data.interval_minutes])].sort((a, b) => a - b).map(minutes => <option key={minutes} value={minutes}>{minutes}</option>)}
        </select></label>}
        <label className="setting-row"><span><strong>{t('gitlabRunDirection')}</strong></span><select value={direction} disabled={busy} onChange={event => setRunMode(event.target.value as RunMode)}>
          <option value="pull">{t('gitlabPull')}</option><option value="push">{t('gitlabPush')}</option><option value="both">{t('gitlabBoth')}</option>
        </select></label>
        <div className="setting-row"><span><strong>{t('lastSynced')}</strong><small>{data.last_sync ? time(data.last_sync) : t('never')}</small></span><Button className="button" type="button" disabled={busy} onClick={() => void work(async () => {
          setResult(undefined)
          try { setResult(await api<SyncResult>(`${path}/sync?mode=${direction}`, { method: 'POST' })) } finally { refresh() }
        })}><CloudDownload size={17} aria-hidden="true" />{t('syncNow')}</Button></div>
        {data.error && !result && <p className="setting-feedback" role="status">{lang === 'en' ? data.error : t('providerError')}</p>}
        {result && <Notice close={() => setResult(undefined)}>{lang === 'zh'
          ? `导入 ${result.imported} 条，更新 ${result.updated} 条，推送 ${result.pushed} 条。冲突 ${result.conflicts} 条，跳过 ${result.skipped} 条。`
          : `Imported ${result.imported}, updated ${result.updated}, pushed ${result.pushed}. ${result.conflicts} conflicts, ${result.skipped} skipped.`}</Notice>}
      </section>}
    </>}
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} />
  </>
}

export function GitLabLinkDialog({ path, open, dismiss, linked, restoreFocus }: {
  path: string; open: boolean; dismiss: () => void; linked: (url: string) => void; restoreFocus: () => void
}) {
  const { t } = usePreferences()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()

  async function recover(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy) return
    const form = event.currentTarget
    const remote_id = String(new FormData(form).get('remote_id') ?? '').trim()
    setBusy(true)
    setError(undefined)
    try {
      const result = await api<{ url: string }>(`${path}/gitlab/link`, { method: 'POST', body: { remote_id } })
      linked(result.url)
      form.reset()
      dismiss()
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  return <Dialog.Root open={open} onOpenChange={(next, event) => {
    if (busy) event.cancel()
    else if (!next) { setError(undefined); dismiss() }
  }} onOpenChangeComplete={next => { if (!next) restoreFocus() }}>
    <Dialog className="confirm embed-dialog">
      <Dialog.Title>{t('gitlabRecover')}</Dialog.Title>
      <Dialog.Description>{t('gitlabRecoverHelp')}</Dialog.Description>
      <form onSubmit={event => void recover(event)}>
        <div className="field"><Input name="remote_id" label={t('gitlabSnippetId')} required inputMode="numeric" pattern="[1-9][0-9]{0,19}" maxLength={20} autoComplete="off" autoFocus /></div>
        {error != null && <ErrorNote error={error} />}
        <div className="form-actions">
          <Dialog.Close render={props => <Button {...props} className="button" disabled={busy}>{t('cancel')}</Button>} />
          <Button className="button" variant="primary" type="submit" disabled={busy}>{t('gitlabRecover')}</Button>
        </div>
      </form>
    </Dialog>
  </Dialog.Root>
}
