import { Input } from '@cloudflare/kumo/components/input'
import { Button, LinkButton } from '@cloudflare/kumo/components/button'
import { DropdownMenu } from '@cloudflare/kumo/components/dropdown'
import { StrictMode, useEffect, useRef, useState } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import { ArrowRight, ChevronDown, Code2, Command, Compass, Eye, EyeOff, GitFork, LibraryBig, LogOut, Plus, Search, Settings2, Star, X } from 'lucide-react'
import { BrowserRouter, Link, Navigate, NavLink, Route, Routes, useLocation, useNavigate, useSearchParams } from 'react-router-dom'
import { api } from './api'
import type { Scope, Session, User } from './api'
import { Editor } from './editor'
import { PreferenceProvider, usePreferences } from './preferences'
import { Settings } from './settings'
import { ButtonLink, Avatar, Empty, ErrorNote, Loading, ThemeButton, useResource } from './ui'
import { Embed, Library, libraryScope, scopeLabels } from './workspace'
import './styles.css'

const navItems = [
  { name: 'mine', icon: LibraryBig },
  { name: 'public', icon: Compass },
  { name: 'starred', icon: Star },
  { name: 'forked', icon: GitFork },
] as const

function Brand({ name = 'Nibble' }: { name?: string }) {
  const { t } = usePreferences()
  return <Link className="brand" to="/" aria-label={t('home')}><img src="/nibble.png" width="40" height="40" alt="" /><span>{name}</span></Link>
}

function SearchBox({ defaultValue, scope }: { defaultValue: string; scope: Scope }) {
  const { t } = usePreferences()
  const [query, setQuery] = useState(defaultValue)
  const go = useNavigate()
  const input = useRef<HTMLInputElement>(null)
  const mac = navigator.userAgent.toLowerCase().includes('mac')

  useEffect(() => {
    function shortcut(event: KeyboardEvent) {
      const target = event.target
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        input.current?.focus()
        input.current?.select()
      } else if (event.key === '/' && !event.metaKey && !event.ctrlKey && !event.altKey && target instanceof HTMLElement
        && !target.closest('input, textarea, select, [contenteditable], [role="alertdialog"], [role="menu"]')) {
        event.preventDefault()
        input.current?.focus()
      }
    }
    document.addEventListener('keydown', shortcut)
    return () => document.removeEventListener('keydown', shortcut)
  }, [])

  function search(event: FormEvent) {
    event.preventDefault()
    go(`/library/${scope}${query.trim() ? `?${new URLSearchParams({ q: query.trim() })}` : ''}`)
    input.current?.blur()
  }

  return <form role="search" className="app-search" onSubmit={search}>
    <label><Search size={17} aria-hidden="true" /><span className="sr-only">{t('search')}</span><Input ref={input} name="q" type="search" value={query} onChange={event => setQuery(event.target.value)} aria-label={t('search')} placeholder={t('search')} maxLength={200} /></label>
    {query ? <Button variant="ghost" shape="square" className="icon-button" aria-label={t('clearSearch')} title={t('clearSearch')} type="button" onClick={() => {
      setQuery('')
      if (defaultValue) go(`/library/${scope}`)
      input.current?.focus()
    }}><X size={16} aria-hidden="true" /></Button> : <kbd aria-hidden="true">{mac ? <Command size={11} /> : 'Ctrl'} K</kbd>}
  </form>
}

function Header({ user, onLogout, scope, searchValue, name }: { user: User | null; onLogout: () => Promise<void>; scope: Scope; searchValue: string; name?: string }) {
  const { t } = usePreferences()
  const [logoutError, setLogoutError] = useState<unknown>()
  return <>
    <header className="app-header">
      <Brand name={name} />
      <SearchBox key={searchValue} defaultValue={searchValue} scope={scope} />
      <div className="header-actions">
        <ThemeButton />
        <ButtonLink variant="primary" className="button new-snippet" to={user ? '/new' : '/signin?next=%2Fnew'} aria-label={t('new')} title={t('new')}><Plus size={19} aria-hidden="true" /><span className="new-snippet-label">{t('new')}</span></ButtonLink>
        {user ? <DropdownMenu>
          <DropdownMenu.Trigger render={<Button variant="ghost" className="account-button" aria-label={t('account')} />}><Avatar name={user.username} /><ChevronDown size={14} aria-hidden="true" /></DropdownMenu.Trigger>
          <DropdownMenu.Content align="end" className="nibble-dropdown">
            <div className="menu-account"><small>{t('currentUser')}</small><strong>{user.username}</strong></div>
            <DropdownMenu.LinkItem render={<Link to="/settings/profile" />} icon={<Settings2 size={16} aria-hidden="true" />}>{t('settings')}</DropdownMenu.LinkItem>
            <DropdownMenu.Item icon={<LogOut size={16} aria-hidden="true" />} onClick={() => void onLogout().catch(setLogoutError)}>{t('signOut')}</DropdownMenu.Item>
          </DropdownMenu.Content>
        </DropdownMenu> : <ButtonLink className="button signin-link" to="/signin">{t('signIn')}</ButtonLink>}
      </div>
    </header>
    {logoutError != null && <ErrorNote error={logoutError} />}
  </>
}

function Sidebar({ session, scope, settings }: { session: Session | undefined; scope: Scope; settings: boolean }) {
  const { t } = usePreferences()
  const user = session?.user
  const location = useLocation()
  const inLibrary = location.pathname === '/' || location.pathname.startsWith('/library') || /^\/gists\/[^/]+\/?$/.test(location.pathname)
  return <aside className="app-sidebar">
    <nav aria-label={t('library')} className="workspace-nav">
      <p className="nav-heading" aria-hidden="true">{t('library')}</p>
      {navItems.filter(item => user || item.name === 'public').map(({ name, icon: Icon }) => <Link key={name} to={`/library/${name}`} aria-current={inLibrary && scope === name ? 'page' : undefined}>
        <Icon size={19} aria-hidden="true" /><span className={name === 'mine' ? 'desktop-name' : undefined}>{t(scopeLabels[name])}</span>{name === 'mine' && <span className="compact-name">{t('library')}</span>}
      </Link>)}
      <Link className="mobile-settings" to="/settings" aria-current={settings ? 'page' : undefined}><Settings2 size={19} aria-hidden="true" /><span>{t('settings')}</span></Link>
    </nav>
    <div className="sidebar-footer">
      <NavLink to="/settings"><Settings2 size={18} aria-hidden="true" /><span>{t('settings')}</span></NavLink>
    </div>
  </aside>
}

function safeNext(value: string | null) {
  if (!value || !value.startsWith('/') || value.startsWith('//') || value.includes('\\')) return '/'
  const url = new URL(value, location.origin)
  return url.origin === location.origin ? `${url.pathname}${url.search}${url.hash}` : '/'
}

function AuthPage({ register, session, logged }: { register: boolean; session: Session | undefined; logged: (user: User) => void }) {
  const { t, prefs, update } = usePreferences()
  const [search] = useSearchParams()
  const go = useNavigate()
  const [show, setShow] = useState(false)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<unknown>()
  const authDestination = safeNext(search.get('next'))
  const challenge = !register && search.get('mfa') === 'totp'
  const title = challenge ? 'twoFactorSignIn' : register ? 'signUp' : 'signIn'
  const help = challenge ? 'twoFactorSignInHelp' : register ? 'registerPrompt' : 'signInPrompt'

  async function authorize(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    setLoading(true)
    setError(undefined)
    const values = new FormData(event.currentTarget)
    try {
      const result = challenge
        ? await api<User>('/auth/mfa', { method: 'POST', body: { code: values.get('code') } })
        : await api<User | { mfa_required: true }>(register ? '/auth/register' : '/auth/login', {
          method: 'POST', body: { username: values.get('username'), password: values.get('credential') },
        })
      if ('mfa_required' in result) {
        go(`/signin?${new URLSearchParams({ mfa: 'totp', next: authDestination })}`, { replace: true })
        return
      }
      logged(result)
      go(authDestination, { replace: true })
    } catch (failure) { setError(failure) } finally { setLoading(false) }
  }

  if (!session) return <div className="auth-screen"><Loading /></div>
  if (session.user) return <Navigate to={authDestination} replace />
  if (register && !session.registration_open) return <Navigate to="/signin" replace />
  const next = search.get('next') ? `?${new URLSearchParams({ next: authDestination })}` : ''
  return <main className="auth-screen" id="main-content">
    <div className="auth-toolbar"><Brand name={session.instance_name} /><div className="cluster"><ThemeButton /><Button className="button" type="button" onClick={() => update({ lang: prefs.lang === 'en' ? 'zh' : 'en' })}>{prefs.lang === 'en' ? '简体中文' : 'English'}</Button></div></div>
    <section className="auth-form" aria-labelledby="auth-title">
      <div className="auth-mark" aria-hidden="true"><Code2 size={32} /></div>
      <h1 id="auth-title">{t(title)}</h1>
      <p>{t(help)}</p>
      <form onSubmit={event => void authorize(event)}>
        {challenge ? <label className="field"><span>{t('authenticatorCode')}</span><Input name="code" autoComplete="one-time-code" autoCapitalize="off" spellCheck={false} required maxLength={64} /></label> : <>
        <label className="field"><span>{t('username')}</span><Input name="username" autoComplete="username" autoCapitalize="off" required maxLength={64} /></label>
        <div className="field"><label htmlFor="auth-credential">{t('password')}</label><span className="credential-input">
          <Input id="auth-credential" name="credential" type={show ? 'text' : 'password'} autoComplete={register ? 'new-password' : 'current-password'} required minLength={register ? 8 : undefined} />
          <Button variant="ghost" shape="square" className="icon-button" type="button" onClick={() => setShow(value => !value)} title={t(show ? 'hidePassword' : 'showPassword')} aria-label={t(show ? 'hidePassword' : 'showPassword')}>{show ? <EyeOff size={18} aria-hidden="true" /> : <Eye size={18} aria-hidden="true" />}</Button>
        </span></div>
        </>}
        {error != null && <ErrorNote error={error} />}
        <Button variant="primary" type="submit" className="button primary" disabled={loading}>{t(loading ? 'loading' : title)}<ArrowRight size={17} aria-hidden="true" /></Button>
      </form>
      {challenge && <p className="auth-other"><Link to={`/signin?${new URLSearchParams({ next: authDestination })}`}>{t('backToSignIn')}</Link></p>}
      {!challenge && (register || session.registration_open) && <p className="auth-other">{t(register ? 'existingAccount' : 'missingAccount')} <Link to={`${register ? '/signin' : '/signup'}${next}`}>{t(register ? 'signIn' : 'signUp')}</Link></p>}
      {!challenge && !register && !!session.oauth_providers?.length && <div className="auth-providers">
        {session.oauth_providers.map(provider => <LinkButton key={provider.name} className="button" href={`/oauth/${encodeURIComponent(provider.name)}`}>{t('providerSignIn')} {provider.label}<ArrowRight size={16} aria-hidden="true" /></LinkButton>)}
      </div>}
    </section>
  </main>
}

function RequireUser({ user, children }: { user: User | null; children: ReactNode }) {
  const location = useLocation()
  return user ? children : <Navigate to={`/signin?next=${encodeURIComponent(location.pathname + location.search)}`} replace />
}

function App() {
  const { t } = usePreferences()
  const session = useResource<Session>('/session')
  const location = useLocation()
  const search = new URLSearchParams(location.search)
  const routeScope = location.pathname.match(/^\/library\/([^/]+)/)?.[1]
  const scope = libraryScope(routeScope ?? search.get('scope'), session.data)
  const user = session.data?.user ?? null
  const settings = location.pathname.startsWith('/settings')

  useEffect(() => { window.scrollTo(0, 0) }, [location.pathname])
  useEffect(() => { document.title = session.data?.instance_name || 'Nibble' }, [session.data?.instance_name])

  function setUser(next: User) {
    const status = session.data
    if (status) session.setData({ ...status, user: next })
    session.refresh()
  }

  async function logout() {
    await api<void>('/auth/logout', { method: 'POST' })
    window.location.replace('/library/public')
  }

  if (location.pathname.startsWith('/embed/')) return <Routes><Route path="/embed/:id" element={<Embed />} /></Routes>
  if (session.error != null && !session.data) return <section className="session-error"><Brand /><ErrorNote error={session.error} retry={session.refresh} /></section>
  if (location.pathname === '/signin' || location.pathname === '/signup') return <AuthPage key={location.pathname} register={location.pathname === '/signup'} session={session.data} logged={setUser} />

  if (session.data?.require_login && !user && !settings) return <Navigate to={`/signin?next=${encodeURIComponent(location.pathname + location.search)}`} replace />

  return <div className="app-shell">
    <a className="skip-link" href="#main-content">{t('skip')}</a>
    <Header user={user} onLogout={logout} scope={scope} searchValue={search.get('q') ?? ''} name={session.data?.instance_name} />
    <div className={`app-grid${settings ? ' settings-active' : ''}`}>
      <Sidebar session={session.data} scope={scope} settings={settings} />
      <main id="main-content" className="app-main" tabIndex={-1}>
        {session.loading && !session.data ? <Loading /> : <Routes>
          <Route path="/" element={<Library session={session.data} />} />
          <Route path="/library/:scope" element={<Library session={session.data} />} />
          <Route path="/gists/:id" element={<Library session={session.data} />} />
          <Route path="/gists/:id/edit" element={<RequireUser user={user}><Editor allowUpload={session.data?.upload_enabled} /></RequireUser>} />
          <Route path="/new" element={<RequireUser user={user}><Editor allowUpload={session.data?.upload_enabled} /></RequireUser>} />
          <Route path="/settings" element={<Settings session={session.data} onUser={setUser} refresh={session.refresh} />} />
          <Route path="/settings/:page" element={<Settings session={session.data} onUser={setUser} refresh={session.refresh} />} />
          <Route path="*" element={<Empty icon={<Search size={26} />} title={t('notFound')}><ButtonLink className="button" to="/">{t('back')}</ButtonLink></Empty>} />
        </Routes>}
      </main>
    </div>
  </div>
}

const root = document.getElementById('root')
if (root) createRoot(root).render(<StrictMode><PreferenceProvider><BrowserRouter><App /></BrowserRouter></PreferenceProvider></StrictMode>)
