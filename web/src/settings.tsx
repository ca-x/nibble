import { Input } from '@cloudflare/kumo/components/input'
import { Button, LinkButton } from '@cloudflare/kumo/components/button'
import { Switch } from '@cloudflare/kumo/components/switch'
import { Select } from '@cloudflare/kumo/components/select'
import { ArrowLeft, ArrowUpRight, Check, ChevronRight, CloudDownload, Code2, Copy, Info, KeyRound, Link2, Monitor, Moon, Plus, Puzzle, ShieldCheck, Sun, UserRound } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { Navigate, NavLink, useNavigate, useParams } from 'react-router-dom'
import { api, ApiError, preferredName } from './api'
import type { DeviceCode, DeviceStatus, GitHubStatus, Session, SshKey, SyncResult, Token, TokenScope, User } from './api'
import { usePreferences } from './preferences'
import { AboutMascot } from './about-mascot'
import { Administration } from './administration'
import { PluginSettings } from './plugins'
import { ShareSettings } from './share-settings'
import { PasskeySettings } from './auth/passkeys'
import { AuthenticatorSettings } from './totp'
import type { CodeTheme, Language, Theme } from './preferences'
import { ButtonLink, Avatar, ConfirmDialog, copyText, Empty, ErrorNote, Loading, Notice, useResource } from './ui'
import type { ConfirmAction } from './ui'

const settingsPages = [
  { name: 'profile', href: 'profile', icon: UserRound },
  { name: 'appearance', href: 'appearance', icon: Monitor },
  { name: 'security', href: 'security', icon: ShieldCheck },
  { name: 'sshKeys', href: 'ssh-keys', icon: Code2 },
  { name: 'tokens', href: 'tokens', icon: KeyRound },
  { name: 'shareLinks', href: 'shares', icon: Link2 },
  { name: 'plugins', href: 'plugins', icon: Puzzle },
  { name: 'administration', href: 'administration', icon: ShieldCheck },
  { name: 'about', href: 'about', icon: Info },
] as const

function SettingRow({ label, hint, control }: { label: string; hint?: string; control: ReactNode }) {
  return <label className="setting-row"><span><strong>{label}</strong>{hint && <small>{hint}</small>}</span>{control}</label>
}

export function Settings({ session, onUser, refresh }: { session: Session | undefined; onUser: (user: User) => void; refresh: () => void }) {
  const user = session?.user ?? null
  const { t } = usePreferences()
  const { page } = useParams()
  const go = useNavigate()
  const section = settingsPages.find(entry => entry.href === page)
  const hasPlugins = Boolean(user && (user.admin || session?.enabled_plugins?.length))
  const accessible = settingsPages.filter(entry => entry.name === 'administration' ? user?.admin
    : entry.name === 'plugins' ? hasPlugins : user || entry.name === 'appearance' || entry.name === 'about')
  if (page === 'github') return <Navigate to={hasPlugins ? '/settings/plugins?tab=github-gist' : '/settings/profile'} replace />
  if (!section) return <Navigate to={user ? '/settings/profile' : '/settings/appearance'} replace />
  if (!user && section.name !== 'appearance' && section.name !== 'about') return <Navigate to={`/signin?next=${encodeURIComponent(`/settings/${section.href}`)}`} replace />

  if (section.name === 'administration' && !user?.admin) return <Navigate to="/settings/profile" replace />
  if (section.name === 'plugins' && !hasPlugins) return <Navigate to="/settings/profile" replace />
  const pane = section.name === 'administration' ? <Administration session={session} refresh={refresh} />
    : section.name === 'about' ? <About session={session} />
    : section.name === 'appearance' ? <Appearance />
    : section.name === 'plugins' && user ? <PluginSettings enabled={session?.enabled_plugins ?? []} admin={user.admin} refresh={refresh} github={<GitHubSettings />} />
      : section.name === 'shareLinks' ? <ShareSettings />
        : section.name === 'tokens' ? <Credentials kind="tokens" />
        : section.name === 'sshKeys' ? <Credentials kind="ssh-keys" />
          : section.name === 'security' ? <Security /> : user && <Profile key={user.id} user={user} onUser={onUser} />

  return <section className="settings-screen" aria-labelledby="settings-title">
    <div className="settings-inner">
      <aside className="settings-nav">
        <ButtonLink variant="ghost" className="button subtle settings-back" to="/"><ArrowLeft size={17} aria-hidden="true" />{t('back')}</ButtonLink>
        <h1 id="settings-title">{t('settings')}</h1>
        {user && <div className="account-preview"><Avatar username={user.username} /><span><strong>{preferredName(user.username, user.display_name)}</strong><small>{t(user.admin ? 'admin' : 'currentUser')}</small></span></div>}
        <nav aria-label={t('settings')} className="settings-links">
          {accessible.map(({ href, name, icon: Icon }) => <NavLink key={href} to={`/settings/${href}`}><Icon size={17} aria-hidden="true" /><span>{t(name)}</span><ChevronRight size={16} aria-hidden="true" /></NavLink>)}
        </nav>
        <label className="field settings-mobile-select"><span className="sr-only">{t('settings')}</span><select value={section.href} onChange={event => go(`/settings/${event.target.value}`)}>
          {accessible.map(({ href, name }) => <option key={href} value={href}>{t(name)}</option>)}
        </select></label>
      </aside>
      <div key={section.name} className="settings-pane">{pane}</div>
    </div>
  </section>
}

function About({ session }: { session?: Session }) {
  const { t } = usePreferences()
  const build = session?.build
  return <>
    <h2>{t('about')}</h2>
    <section className="setting-group about-panel" aria-labelledby="about-name">
      <div className="about-info">
        <div className="about-identity"><img src={session?.instance_logo || '/nibble.png'} alt="" width={64} height={64} /><h3 id="about-name">{session?.instance_name || 'Nibble'}</h3></div>
        {build && <dl className="about-details">
          <div className="setting-row"><dt>{t('version')}</dt><dd><code>{build.version}</code></dd></div>
          <div className="setting-row"><dt>{t('sourceRepository')}</dt><dd><a href={build.repository} target="_blank" rel="noreferrer">{build.repository.replace(/^https:\/\//, '')}<ArrowUpRight size={15} aria-hidden="true" /></a></dd></div>
        </dl>}
      </div>
      <AboutMascot />
    </section>
  </>
}

function Appearance() {
  const { prefs, t, update } = usePreferences()
  const appearances: { theme: Theme; icon: typeof Sun }[] = [
    { theme: 'system', icon: Monitor }, { theme: 'light', icon: Sun }, { theme: 'dark', icon: Moon },
  ]
  return <>
    <h2>{t('appearance')}</h2>
    <section className="setting-group" aria-label={t('interface')}>
      <div className="setting-group-heading"><h3>{t('interface')}</h3></div>
      <fieldset className="theme-panel">
        <legend className="sr-only">{t('display')}</legend>
        <h4>{t('display')}</h4>
        <p>{t('displayHelp')}</p>
        <div className="theme-options">
          {appearances.map(({ theme, icon: Icon }) => <label className={`theme-option${prefs.theme === theme ? ' picked' : ''}`} key={theme}>
            <input className="sr-only" type="radio" name="theme" value={theme} checked={prefs.theme === theme} onChange={() => update({ theme })} />
            <span className={`theme-swatch ${theme}`} aria-hidden="true"><span /><span /><span /></span>
            <span><Icon size={16} aria-hidden="true" />{t(theme)}{prefs.theme === theme && <Check size={15} aria-hidden="true" className="theme-check" />}</span>
          </label>)}
        </div>
      </fieldset>
      <SettingRow label={t('language')} hint={t('langHelp')} control={<select value={prefs.lang} onChange={event => update({ lang: event.target.value as Language })}>
        <option value="en" lang="en">English</option><option value="zh" lang="zh-CN">简体中文</option>
      </select>} />
    </section>
    <section className="setting-group" aria-label={t('editor')}>
      <div className="setting-group-heading"><h3>{t('editor')}</h3></div>
      <div className="setting-row">
        <span><strong>{t('codeTheme')}</strong><small id="code-theme-help">{t('codeThemeHelp')}</small></span>
        <Select<CodeTheme> className="code-theme-select" aria-label={t('codeTheme')} render={<button aria-describedby="code-theme-help" />} value={prefs.codeTheme}
          onValueChange={codeTheme => { if (codeTheme) update({ codeTheme }) }} items={[
            { value: 'auto', label: t('codeThemeAuto') }, { value: 'light', label: t('codeThemeLight') }, { value: 'one-dark', label: 'One Dark' },
          ]} />
      </div>
      <SettingRow label={t('indent')} hint={t('indentHelp')} control={<select value={prefs.indent} onChange={event => update({ indent: event.target.value as typeof prefs.indent })}>
        <option value="2">{t('spaces2')}</option><option value="4">{t('spaces4')}</option><option value="tab">{t('useTabs')}</option>
      </select>} />
      <SettingRow label={t('lineNumbers')} hint={t('lineNumbersHelp')} control={<Switch className="setting-switch" aria-label={t('lineNumbers')} checked={prefs.lineNumbers} onCheckedChange={lineNumbers => update({ lineNumbers })} />} />
    </section>
  </>
}

function Profile({ user, onUser }: { user: User; onUser: (user: User) => void }) {
  const { t } = usePreferences()
  const [username, setUsername] = useState(user.username)
  const [email, setEmail] = useState(user.email ?? '')
  const [name, setName] = useState(user.display_name ?? '')
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [error, setError] = useState<unknown>()
  async function save(event: FormEvent) {
    event.preventDefault()
    setSaving(true)
    setError(undefined)
    setSaved(false)
    try {
      const changed = await api<User>('/settings/account', { method: 'PATCH', body: { username: username === user.username ? undefined : username, email, display_name: name.trim() === (user.display_name ?? '') ? undefined : name } })
      setUsername(changed.username)
      setName(changed.display_name ?? '')
      onUser(changed)
      setSaved(true)
    } catch (failure) { setError(failure) } finally { setSaving(false) }
  }
  return <><h2>{t('profile')}</h2><form className="setting-group setting-form" onSubmit={event => void save(event)}>
    <label className="field"><span>{t('username')}</span><Input value={username} onChange={event => { setUsername(event.target.value); setError(undefined); setSaved(false) }} autoComplete="username" required spellCheck={false} pattern={username.toLowerCase() === user.username ? undefined : '[a-zA-Z0-9][a-zA-Z0-9\\-]{1,23}'} aria-describedby="profile-username-help" /><small id="profile-username-help">{t('renameHelp')}</small></label>
    <label className="field"><span>{t('displayName')}</span><Input value={name} onChange={event => setName(event.target.value)} autoComplete="nickname" maxLength={100} aria-describedby="profile-nickname-help" /><small id="profile-nickname-help">{t('nicknameHelp')}</small></label>
    <label className="field"><span>{t('email')}</span><Input type="email" value={email} onChange={event => setEmail(event.target.value)} autoComplete="email" /></label>
    {error instanceof ApiError && error.status === 409 ? <p className="error-note" role="alert">{t('usernameTaken')}</p> : error != null && <ErrorNote error={error} />}
    {saved && <Notice close={() => setSaved(false)}>{t('saved')}</Notice>}
    <Button variant="primary" type="submit" className="button primary" disabled={saving}>{t('saveProfile')}</Button>
  </form></>
}

function Security() {
  const { t } = usePreferences()
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [error, setError] = useState<unknown>()
  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const form = event.currentTarget
    const values = new FormData(form)
    setSaving(true)
    setError(undefined)
    setSaved(false)
    try {
      await api('/settings/account', { method: 'PATCH', body: { current_password: values.get('current'), password: values.get('next') } })
      form.reset()
      setSaved(true)
    } catch (failure) { setError(failure) } finally { setSaving(false) }
  }
  return <><h2>{t('security')}</h2><form className="setting-group setting-form" onSubmit={event => void save(event)}>
    <h3>{t('changePassword')}</h3>
    <label className="field"><span>{t('currentPassword')}</span><Input name="current" type="password" autoComplete="current-password" required /></label>
    <label className="field"><span>{t('newPassword')}</span><Input name="next" type="password" minLength={8} autoComplete="new-password" required /></label>
    {error != null && <ErrorNote error={error} />}
    {saved && <Notice close={() => setSaved(false)}>{t('saved')}</Notice>}
    <Button variant="primary" type="submit" className="button primary" disabled={saving}>{t('changePassword')}</Button>
  </form><AuthenticatorSettings /><PasskeySettings /></>
}

function Credentials({ kind }: { kind: 'tokens' | 'ssh-keys' }) {
  const { t, time } = usePreferences()
  const isToken = kind === 'tokens'
  const path = `/settings/${kind}`
  const items = useResource<(Token | SshKey)[]>(path)
  const [open, setOpen] = useState(false)
  const [secret, setSecret] = useState<string>()
  const [copied, setCopied] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<unknown>()
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const [name, setName] = useState('')
  const [key, setKey] = useState('')
  const [scope, setScope] = useState<TokenScope>('all')
  const scopes = { all: t('scopeAll'), read: t('scopeRead'), write: t('scopeWrite') }

  async function create(event: FormEvent) {
    event.preventDefault()
    setSaving(true)
    setError(undefined)
    setSecret(undefined)
    setCopied(false)
    try {
      const result = await api<Token | SshKey>(path, { method: 'POST', body: { name: name.trim(), ...(isToken ? { scope } : { key: key.trim() }) } })
      if ('token' in result && result.token) setSecret(result.token)
      setName('')
      setKey('')
      setOpen(false)
      items.refresh()
    } catch (failure) { setError(failure) } finally { setSaving(false) }
  }

  return <>
    <div className="section-head settings-pane-head"><h2>{t(isToken ? 'tokens' : 'sshKeys')}</h2>{!open && <Button variant="primary" type="button" className="button primary" onClick={() => setOpen(true)}><Plus size={17} aria-hidden="true" />{t(isToken ? 'newToken' : 'addKey')}</Button>}</div>
    <p className="settings-description">{t(isToken ? 'tokenHelp' : 'sshHelp')}</p>
    {items.error != null && <ErrorNote error={items.error} retry={items.refresh} />}
    {error != null && <ErrorNote error={error} />}
    {items.loading && !items.data && <Loading />}
    {open && <form className="setting-group setting-form" onSubmit={event => void create(event)}>
      <label className="field"><span>{t(isToken ? 'tokenName' : 'keyLabel')}</span><Input value={name} onChange={event => setName(event.target.value)} required /></label>
      {isToken && <label className="field"><span>{t('scope')}</span><select value={scope} onChange={event => setScope(event.target.value as TokenScope)}>{Object.entries(scopes).map(([value, label]) => <option key={value} value={value}>{label}</option>)}</select></label>}
      {!isToken && <label className="field"><span>{t('publicKey')}</span><textarea rows={4} value={key} onChange={event => setKey(event.target.value)} required spellCheck={false} placeholder="ssh-ed25519 AAAA…" /></label>}
      <div className="form-actions"><Button className="button" type="button" onClick={() => setOpen(false)}>{t('cancel')}</Button><Button variant="primary" type="submit" className="button primary" disabled={saving}>{t(isToken ? 'newToken' : 'addKey')}</Button></div>
    </form>}
    {secret && <div className="one-time"><Notice close={() => { setSecret(undefined); setCopied(false) }}>{t('tokenOnce')}</Notice><div><code>{secret}</code><Button size="sm" className="button small" type="button" onClick={() => {
      void copyText(secret).then(() => setCopied(true)).catch(setError)
    }}><Copy size={16} aria-hidden="true" />{t(copied ? 'copied' : 'copy')}</Button></div></div>}
    {items.data?.length === 0 && <Empty icon={isToken ? <KeyRound size={25} /> : <Code2 size={25} />} title={t(isToken ? 'noTokens' : 'noKeys')} />}
    {!!items.data?.length && <ul className="setting-group setting-list">
      {items.data.map(item => <li key={item.id}><KeyRound size={19} aria-hidden="true" /><div><strong>{item.name}</strong><small><time dateTime={item.created_at}>{time(item.created_at)}</time>{'scope' in item && item.scope ? ` · ${scopes[item.scope]}` : ''}{'fingerprint' in item && item.fingerprint ? ` · ${item.fingerprint}` : ''}</small></div><Button variant="secondary-destructive" size="sm" className="button small danger-text" type="button" onClick={() => setConfirm({ title: t(isToken ? 'revokeQuestion' : 'remove'), body: t(isToken ? 'revokeHelp' : 'removeKeyHelp'), label: t(isToken ? 'revoke' : 'remove'), destroy: true, action: async () => {
        await api<void>(`${path}/${encodeURIComponent(item.id)}`, { method: 'DELETE' })
        items.refresh()
      } })}>{t(isToken ? 'revoke' : 'remove')}</Button></li>)}
    </ul>}
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} />
  </>
}

function GitHubSettings() {
  const { t, lang, time } = usePreferences()
  const { data, error: loadError, loading, refresh, setData } = useResource<GitHubStatus>('/github')
  const [device, setDevice] = useState<DeviceCode | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  const [result, setResult] = useState<SyncResult>()
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)

  const complete = useCallback(() => { setDevice(null); refresh() }, [refresh])

  async function work(exec: () => Promise<void>) {
    if (busy) return
    setBusy(true)
    setError(undefined)
    try { await exec() } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  function startAuthorization() {
    return work(async () => setDevice(await api<DeviceCode>('/github/device', { method: 'POST' })))
  }

  const summary = result && (lang === 'zh'
    ? `导入 ${result.imported} 条，更新 ${result.updated} 条，推送 ${result.pushed} 条。冲突 ${result.conflicts} 条，跳过 ${result.skipped} 条。`
    : `Imported ${result.imported}, updated ${result.updated}, pushed ${result.pushed}. ${result.conflicts} conflicts, ${result.skipped} skipped.`)

  const mode = data?.auto_pull ? (data.auto_push ? 'both' : 'pull') : data?.auto_push ? 'push' : 'manual'

  function saveSync(next: string, interval_minutes: number) {
    return work(async () => {
      setData(await api<GitHubStatus>('/github', { method: 'PATCH', body: {
        auto_pull: next === 'pull' || next === 'both', auto_push: next === 'push' || next === 'both', interval_minutes,
      } }))
    })
  }

  return <>
    <h2>{t('github')}</h2>
    <p className="settings-description">{t('githubHelp')}</p>
    {loadError != null && <ErrorNote error={loadError} retry={refresh} />}
    {error != null && <ErrorNote error={error} />}
    {loading && !data && <Loading />}
    {data && !data.enabled && <Notice>{t('githubDisabled')}</Notice>}
    {data?.enabled && <>
      <section className="setting-group integration" aria-label={t('github')}>
        <div className="integration-identity"><span className="integration-icon"><Link2 size={22} aria-hidden="true" /></span><span><strong>GitHub</strong><small>{data.connected ? `${t('connected')}${data.username ? ` · @${data.username}` : ''}` : t('disconnected')}</small></span></div>
        {data.connected ? <Button variant="secondary-destructive" className="button danger-text" type="button" onClick={() => setConfirm({ title: t('disconnectQuestion'), body: t('disconnectHelp'), label: t('disconnect'), destroy: true, action: async () => {
          await api('/github', { method: 'DELETE' })
          setResult(undefined)
          refresh()
        } })}>{t('disconnect')}</Button> : !device && <Button variant="primary" className="button primary" type="button" disabled={busy} onClick={() => void startAuthorization()}>{t('connect')}</Button>}
        {device && !data.connected && <DeviceAuthorization key={device.user_code} code={device} complete={complete} cancel={() => setDevice(null)} restart={startAuthorization} busy={busy} />}
      </section>
      {data.connected && <section className="setting-group" aria-label={t('sync')}>
        <div className="setting-group-heading"><h3>{t('sync')}</h3></div>
        <SettingRow label={t('syncMode')} hint={t('syncModeHelp')} control={<select value={mode} disabled={busy} onChange={event => void saveSync(event.target.value, data.interval_minutes)}>
          <option value="manual">{t('syncManual')}</option><option value="pull">{t('syncPull')}</option><option value="push">{t('syncPush')}</option><option value="both">{t('syncBoth')}</option>
        </select>} />
        {mode !== 'manual' && <SettingRow label={t('interval')} control={<select value={data.interval_minutes} disabled={busy} onChange={event => void saveSync(mode, Number(event.target.value))}>
          {[...new Set([5, 15, 30, 60, 120, 240, data.interval_minutes])].sort((a, b) => a - b).map(minutes => <option key={minutes} value={minutes}>{minutes}</option>)}
        </select>} />}
        <div className="setting-row"><span><strong>{t('lastSynced')}</strong><small>{data.last_sync ? time(data.last_sync) : t('never')}</small></span><Button className="button" type="button" disabled={busy} onClick={() => void work(async () => {
          setResult(await api<SyncResult>('/github/sync', { method: 'POST' }))
          refresh()
        })}><CloudDownload size={17} aria-hidden="true" />{t(mode === 'manual' ? 'pull' : 'syncNow')}</Button></div>
        {data.error && <p className="setting-feedback" role="status">{lang === 'en' ? data.error : t('providerError')}</p>}
        {summary && <Notice close={() => setResult(undefined)}>{summary}</Notice>}
      </section>}
    </>}
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} />
  </>
}

function DeviceAuthorization({ code, complete, cancel, restart, busy }: { code: DeviceCode; complete: () => void; cancel: () => void; restart: () => Promise<void>; busy: boolean }) {
  const { t } = usePreferences()
  const [status, setStatus] = useState<DeviceStatus['status']>('pending')
  const [error, setError] = useState<unknown>()
  const [pollFailed, setPollFailed] = useState(false)
  const [copied, setCopied] = useState(false)
  const verification = URL.canParse(code.verification_uri) ? new URL(code.verification_uri) : null
  const verifyUrl = verification?.protocol === 'https:' && verification.hostname === 'github.com' ? verification.href : 'https://github.com/login/device'
  useEffect(() => {
    const controller = new AbortController()
    const expires = Date.now() + code.expires_in * 1000
    let timeout: ReturnType<typeof setTimeout>
    function pollAfter(seconds: number) {
      timeout = setTimeout(() => void poll(), Math.min(Math.max(1, seconds) * 1000, Math.max(0, expires - Date.now())))
    }
    async function poll() {
      if (controller.signal.aborted) return
      if (Date.now() >= expires) { setStatus('expired'); return }
      try {
        const response = await api<DeviceStatus>('/github/device/poll', { method: 'POST', signal: controller.signal })
        setStatus(response.status)
        if (response.status === 'connected') complete()
        else if (response.status === 'slow_down' || response.status === 'pending') pollAfter(response.interval || code.interval)
      } catch (failure) {
        if (!controller.signal.aborted) { setError(failure); setPollFailed(true) }
      }
    }
    pollAfter(code.interval)
    return () => { controller.abort(); clearTimeout(timeout) }
  }, [code, complete])

  const finished = status === 'expired' || status === 'denied' || pollFailed

  return <div className="device">
    {!finished && <><p>{t('deviceHelp')}</p>
      <div className="device-code"><span className="sr-only">{t('verificationCode')}</span><code>{code.user_code}</code><Button size="sm" className="button small" type="button" onClick={() => void copyText(code.user_code).then(() => setCopied(true)).catch(setError)}><Copy size={16} aria-hidden="true" />{t(copied ? 'copied' : 'copy')}</Button></div></>}
    {error != null && <ErrorNote error={error} />}
    {error == null && <p className="quiet" role="status">{t(status === 'expired' ? 'expired' : status === 'denied' ? 'denied' : 'waiting')}</p>}
    <div className="cluster">
      {finished ? <Button variant="primary" className="button primary" type="button" disabled={busy} onClick={() => void restart()}>{t('retry')}</Button>
        : <LinkButton variant="primary" className="button primary" href={verifyUrl} target="_blank" rel="noreferrer">{t('authorize')}<ArrowUpRight size={15} aria-hidden="true" /></LinkButton>}
      <Button className="button" type="button" disabled={busy} onClick={cancel}>{t('cancel')}</Button>
    </div>
  </div>
}
