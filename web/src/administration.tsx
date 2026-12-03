import { Button } from '@cloudflare/kumo/components/button'
import { Switch } from '@cloudflare/kumo/components/switch'
import { ArchiveRestore, Trash2, UsersRound } from 'lucide-react'
import { useState } from 'react'
import { Link } from 'react-router-dom'
import { api, gistApi } from './api'
import type { GistSummary, Session, User } from './api'
import { Invitations } from './invitations'
import { usePreferences } from './preferences'
import { Avatar, ConfirmDialog, ErrorNote, Loading, Notice, useResource, VisibilityLabel } from './ui'
import type { ConfirmAction } from './ui'

export function Administration({ session, refresh }: { session: Session | undefined; refresh: () => void }) {
  const { t, lang } = usePreferences()
  const [screen, setScreen] = useState<'registration' | 'users' | 'snippets' | 'invitations'>('registration')
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const [error, setError] = useState<unknown>()
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<string>()
  const users = useResource<User[]>(screen === 'users' ? '/admin/users' : null)
  const gists = useResource<GistSummary[]>(screen === 'snippets' ? '/admin/gists' : null)

  async function change(open: boolean, require_login: boolean | undefined) {
    if (busy) return
    setBusy(true)
    setError(undefined)
    setNotice(undefined)
    try {
      await api('/admin/registration', { method: 'PUT', body: { open, require_login } })
      refresh()
      setNotice(t('saved'))
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  function reconcile() {
    setConfirm({ title: t('reconcileQuestion'), body: t('reconcileHint'), label: t('reconcile'), action: async () => {
      const { repositories } = await api<{ repositories: number }>('/admin/reconcile', { method: 'POST' })
      setNotice(lang === 'zh' ? `已校对 ${repositories} 个仓库。` : `Reconciled ${repositories} repositories.`)
    } })
  }

  return <>
    <h2>{t('administration')}</h2>
    <nav className="detail-tabs" aria-label={t('administration')}>
      {(['registration', 'users', 'snippets', 'invitations'] as const).map(key => <button className={key === screen ? 'active' : undefined} type="button" key={key} aria-current={key === screen ? 'page' : undefined} onClick={() => { setScreen(key); setNotice(undefined) }}>{t(key)}</button>)}
    </nav>
    {error != null && <ErrorNote error={error} />}
    {notice && <Notice close={() => setNotice(undefined)}>{notice}</Notice>}
    {screen === 'registration' && <>
      <section className="setting-group" aria-label={t('registration')}>
        <div className="setting-group-heading"><h3>{t('registration')}</h3></div>
        <label className="setting-row"><span><strong>{t('registration')}</strong><small>{t('registrationHint')}</small></span><Switch className="setting-switch" aria-label={t('registration')} checked={session?.registration_open ?? false} disabled={busy} onCheckedChange={checked => void change(checked, undefined)} /></label>
        <label className="setting-row"><span><strong>{t('requireLogin')}</strong><small>{t('requireLoginHint')}</small></span><Switch className="setting-switch" aria-label={t('requireLogin')} checked={session?.require_login ?? false} disabled={busy} onCheckedChange={checked => void change(session?.registration_open ?? false, checked)} /></label>
      </section>
      <section className="setting-group" aria-label={t('maintenance')}>
        <div className="setting-group-heading"><h3>{t('maintenance')}</h3></div>
        <div className="setting-row"><span><strong>{t('reconcile')}</strong><small>{t('reconcileHint')}</small></span><Button className="button" type="button" onClick={reconcile}><ArchiveRestore size={17} aria-hidden="true" />{t('reconcile')}</Button></div>
      </section>
    </>}
    {screen === 'users' && <>
      {users.error != null && <ErrorNote error={users.error} retry={users.refresh} />}
      {users.loading && <Loading />}
      {users.data?.length === 0 && <p className="quiet"><UsersRound size={16} aria-hidden="true" /> {t('noUsers')}</p>}
      {!!users.data?.length && <ul className="setting-group setting-list" aria-label={t('users')}>
        {users.data.map(user => <li key={user.id}><Avatar name={user.username} small /><div><Link to={`/library/public?owner=${encodeURIComponent(user.username)}`}>{user.display_name || user.username}</Link><small>@{user.username}{user.email && ` · ${user.email}`}</small></div>{user.admin && <span className="visibility">{t('admin')}</span>}</li>)}
      </ul>}
    </>}
    {screen === 'snippets' && <>
      {gists.error != null && <ErrorNote error={gists.error} retry={gists.refresh} />}
      {gists.loading && <Loading />}
      {gists.data?.length === 0 && <p className="quiet">{t('noSnippets')}</p>}
      {!!gists.data?.length && <ul className="setting-group setting-list" aria-label={t('snippets')}>
        {gists.data.map(gist => <li key={gist.id}><Avatar name={gist.owner} small /><div><Link to={`/gists/${encodeURIComponent(gist.id)}`}>{gist.title}</Link><small>{gist.owner}</small><div className="cluster"><VisibilityLabel visibility={gist.visibility} archived={gist.archived} /></div></div><Button variant="secondary-destructive" className="button danger-text" type="button" onClick={() => setConfirm({ title: t('deleteQuestion'), body: t('deleteHelp'), label: t('delete'), destroy: true, action: async () => {
          await api(gistApi(gist.id), { method: 'DELETE' })
          gists.refresh()
        } })}><Trash2 size={16} aria-hidden="true" />{t('delete')}</Button></li>)}
      </ul>}
    </>}
    {screen === 'invitations' && <Invitations />}
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} />
  </>
}
