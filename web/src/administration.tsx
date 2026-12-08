import { Button } from '@cloudflare/kumo/components/button'
import { Switch } from '@cloudflare/kumo/components/switch'
import { ArchiveRestore, Trash2, UsersRound } from 'lucide-react'
import { useState } from 'react'
import { Link } from 'react-router-dom'
import { api, gistApi, preferredName } from './api'
import type { GistSummary, RegistrationPolicy, Session, User } from './api'
import { Invitations } from './invitations'
import { usePreferences } from './preferences'
import { Avatar, ConfirmDialog, ErrorNote, Loading, Notice, useResource, VisibilityLabel } from './ui'
import type { ConfirmAction } from './ui'
import { SiteBrandingSettings } from './branding'
import { SearchSettingsPanel } from './search-settings'
import { AiSettingsPanel } from './ai-settings'

type RegistrationSettings = { registration_policy: RegistrationPolicy; require_login: boolean | null }

export function Administration({ session, refresh }: { session: Session | undefined; refresh: () => void }) {
  const { t, lang } = usePreferences()
  const [screen, setScreen] = useState<'registration' | 'branding' | 'aiSettings' | 'semanticSearch' | 'users' | 'snippets' | 'invitations'>('registration')
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const [error, setError] = useState<unknown>()
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<string>()
  const [saved, setSaved] = useState<{ session: Session; settings: RegistrationSettings }>()
  const users = useResource<User[]>(screen === 'users' ? '/admin/users' : null)
  const gists = useResource<GistSummary[]>(screen === 'snippets' ? '/admin/gists' : null)
  const settings = saved?.session === session ? saved?.settings : undefined
  const policy = settings?.registration_policy ?? session?.registration_policy
  const requireLogin = settings?.require_login ?? session?.require_login ?? false

  async function change(input: { open?: boolean; require_login?: boolean }) {
    if (busy || !session) return
    setBusy(true)
    setError(undefined)
    setNotice(undefined)
    try {
      const settings = await api<RegistrationSettings>('/admin/registration', { method: 'PUT', body: input })
      setSaved({ session, settings: { ...settings, require_login: settings.require_login ?? requireLogin } })
      refresh()
      setNotice(t('saved'))
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  function reconcile() {
    setConfirm({ title: t('reconcileQuestion'), body: t('reconcileHint'), label: t('reconcile'), action: async () => {
      const { repositories } = await api<{ repositories: number }>('/admin/reconcile', { method: 'POST' })
      setNotice(lang === 'zh' ? `已扫描 ${repositories} 个仓库。` : `Scanned ${repositories} repositories.`)
    } })
  }

  return <>
    <h2>{t('administration')}</h2>
    <nav className="detail-tabs administration-tabs" aria-label={t('administration')}>
      {(['registration', 'branding', 'aiSettings', 'semanticSearch', 'users', 'snippets', 'invitations'] as const).map(key => <button className={key === screen ? 'active' : undefined} type="button" key={key} aria-current={key === screen ? 'page' : undefined} onClick={() => { setScreen(key); setNotice(undefined) }}>{t(key)}</button>)}
    </nav>
    {error != null && <ErrorNote error={error} />}
    {notice && <Notice close={() => setNotice(undefined)}>{notice}</Notice>}
    {screen === 'branding' && <SiteBrandingSettings refreshSession={refresh} />}
    {screen === 'aiSettings' && <AiSettingsPanel refreshSession={refresh} />}
    {screen === 'semanticSearch' && <SearchSettingsPanel />}
    {screen === 'registration' && <>
      <section className="setting-group" aria-label={t('registration')}>
        <div className="setting-group-heading"><h3>{t('registration')}</h3></div>
        <label className="setting-row" htmlFor="allow-registration">
          <span><strong id="allow-registration-label">{t('allowRegistration')}</strong><small id="allow-registration-hint">{t('registrationHint')}{policy === 'invitation_only' && ` ${t('registrationInviteOnly')}`}</small></span>
          <Switch id="allow-registration" className="setting-switch" aria-labelledby="allow-registration-label" aria-describedby="allow-registration-hint" checked={policy === 'open' || policy === 'invitation_only'} disabled={busy || !session} onCheckedChange={open => void change({ open })} />
        </label>
        <label className="setting-row"><span><strong>{t('requireLogin')}</strong><small>{t('requireLoginHint')}</small></span><Switch className="setting-switch" aria-label={t('requireLogin')} checked={requireLogin} disabled={busy || !session} onCheckedChange={require_login => void change({ require_login })} /></label>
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
        {users.data.map(user => <li key={user.id}><Avatar username={user.username} small /><div><Link to={`/library/public?owner=${encodeURIComponent(user.username)}`}>{preferredName(user.username, user.display_name)}</Link><small>@{user.username}{user.email && ` · ${user.email}`}</small></div>{user.admin && <span className="visibility">{t('admin')}</span>}</li>)}
      </ul>}
    </>}
    {screen === 'snippets' && <>
      {gists.error != null && <ErrorNote error={gists.error} retry={gists.refresh} />}
      {gists.loading && <Loading />}
      {gists.data?.length === 0 && <p className="quiet">{t('noSnippets')}</p>}
      {!!gists.data?.length && <ul className="setting-group setting-list" aria-label={t('snippets')}>
        {gists.data.map(gist => <li key={gist.id}><Avatar username={gist.owner} small /><div><Link to={`/gists/${encodeURIComponent(gist.id)}`}>{gist.title}</Link><small>{preferredName(gist.owner, gist.owner_display_name)}</small><div className="cluster"><VisibilityLabel visibility={gist.visibility} archived={gist.archived} /></div></div><Button variant="secondary-destructive" className="button danger-text" type="button" onClick={() => setConfirm({ title: t('deleteQuestion'), body: t('deleteHelp'), label: t('delete'), destroy: true, action: async () => {
          await api(gistApi(gist.id), { method: 'DELETE' })
          gists.refresh()
        } })}><Trash2 size={16} aria-hidden="true" />{t('delete')}</Button></li>)}
      </ul>}
    </>}
    {screen === 'invitations' && <>
      {policy === 'closed' && <p className="quiet">{t('invitationsPaused')}</p>}
      <Invitations />
    </>}
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} />
  </>
}
