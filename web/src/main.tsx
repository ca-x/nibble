import { Input } from '@cloudflare/kumo/components/input'
import { Button, LinkButton } from '@cloudflare/kumo/components/button'
import { DropdownMenu } from '@cloudflare/kumo/components/dropdown'
import { lazy, StrictMode, Suspense, useEffect, useRef, useState } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import { ArrowRight, ChevronDown, ChevronLeft, ChevronRight, Code2, Command, Compass, Eye, EyeOff, GitFork, LibraryBig, ListTree, LogOut, Plus, Search, Settings2, Star, X } from 'lucide-react'
import { BrowserRouter, Link, Navigate, NavLink, Route, Routes, useLocation, useMatch, useNavigate, useSearchParams } from 'react-router-dom'
import { api, preferredName } from './api'
import type { Scope, Session, User } from './api'
import { MfaForm, PasskeySignIn } from './auth/passkeys'
import { Discovery, discoveryPath, GistDiscovery, UserDiscovery } from './discovery'
import { PreferenceProvider, usePreferences } from './preferences'
import { SharePage, shareRequest } from './share'
import { isShareDocument } from './share-link'
import { ButtonLink, Avatar, Empty, ErrorNote, Loading, ThemeButton, useResource } from './ui'
import { Embed } from './embed'
import { Library, libraryScope, scopeLabels } from './workspace'
import './styles.css'
import './interaction.css'

const Assistant = lazy(() => import('./assistant').then(module => ({ default: module.Assistant })))
const Settings = lazy(() => import('./settings').then(module => ({ default: module.Settings })))
const Editor = lazy(() => import('./editor').then(module => ({ default: module.Editor })))

const navItems = [
  { name: 'mine', icon: LibraryBig },
  { name: 'public', icon: Compass },
  { name: 'starred', icon: Star },
  { name: 'forked', icon: GitFork },
] as const

function Brand({ name = 'Nibble', logo = '/nibble.png' }: { name?: string; logo?: string }) {
  const { t } = usePreferences()
  return <Link className="brand" to="/" aria-label={`${name} · ${t('home')}`}><img src={logo} width="40" height="40" alt="" /><span>{name}</span></Link>
}

function SearchBox({ defaultValue, scope }: { defaultValue: string; scope: Scope }) {
  const { t } = usePreferences()
  const [query, setQuery] = useState(defaultValue)
  const [params] = useSearchParams()
  const inLibrary = useMatch('/library/:scope')
  const inDetail = useMatch('/gists/:id')
  useEffect(() => setQuery(defaultValue), [defaultValue])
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

  function search(text: string) {
    const next = new URLSearchParams()
    if (inLibrary || inDetail) {
      for (const key of ['topic', 'owner', 'sort']) {
        const value = params.get(key)
        if (value && !(key === 'sort' && !text && value === 'relevance')) next.set(key, value)
      }
    }
    if (text) next.set('q', text)
    go(`/library/${scope}${next.size ? `?${next}` : ''}`)
  }

  return <form role="search" className="app-search" onSubmit={event => {
    event.preventDefault()
    search(query.trim())
    if (window.matchMedia('(max-width: 57rem)').matches) input.current?.blur()
  }}>
    <label><Search size={17} aria-hidden="true" /><span className="sr-only">{t('search')}</span><Input ref={input} name="q" type="search" value={query} onKeyDown={event => {
      if (event.key !== 'ArrowDown' || event.nativeEvent.isComposing || query.trim() !== defaultValue) return
      const row = document.querySelector<HTMLElement>('.snippet-row')
      if (row) {
        event.preventDefault()
        row.focus()
      }
    }} onChange={event => setQuery(event.target.value)} aria-label={t('search')} placeholder={t('search')} maxLength={200} /></label>
    {query ? <Button variant="ghost" shape="square" className="icon-button" aria-label={t('clearSearch')} title={t('clearSearch')} type="button" onClick={() => {
      setQuery('')
      if (defaultValue) search('')
      input.current?.focus()
    }}><X size={16} aria-hidden="true" /></Button> : <kbd aria-hidden="true">{mac ? <Command size={11} /> : 'Ctrl'} K</kbd>}
  </form>
}

function Header({ user, onLogout, scope, searchValue, name, logo }: { user: User | null; onLogout: () => Promise<void>; scope: Scope; searchValue: string; name?: string; logo?: string }) {
  const { t } = usePreferences()
  const [logoutError, setLogoutError] = useState<unknown>()
  const nickname = user ? preferredName(user.username, user.display_name) : ''
  return <>
    <header className="app-header">
      <Brand name={name} logo={logo} />
      <SearchBox defaultValue={searchValue} scope={scope} />
      <div className="header-actions">
        <ThemeButton />
        <ButtonLink variant="primary" className="button new-snippet" to={user ? '/new' : '/signin?next=%2Fnew'} aria-label={t('new')} title={t('new')}><Plus size={19} aria-hidden="true" /><span className="new-snippet-label">{t('new')}</span></ButtonLink>
        {user ? <DropdownMenu>
          <DropdownMenu.Trigger render={<Button variant="ghost" className="account-button" aria-label={t('account')} />}><Avatar username={user.username} /><ChevronDown size={14} aria-hidden="true" /></DropdownMenu.Trigger>
          <DropdownMenu.Content align="end" className="nibble-dropdown">
            <div className="menu-account"><small>{t('currentUser')}</small><strong>{nickname}</strong>{nickname !== user.username && <small>@{user.username}</small>}</div>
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
  const { t, prefs, update } = usePreferences()
  const user = session?.user
  const location = useLocation()
  const inLibrary = location.pathname === '/' || location.pathname.startsWith('/library') || /^\/gists\/[^/]+\/?$/.test(location.pathname)
  const sidebarAction = t(prefs.sidebarCollapsed ? 'expandSidebar' : 'collapseSidebar')
  const Chevron = prefs.sidebarCollapsed ? ChevronRight : ChevronLeft
  return <aside className="app-sidebar">
    <Button type="button" variant="ghost" className="sidebar-toggle" aria-expanded={!prefs.sidebarCollapsed} aria-controls="workspace-nav" aria-label={sidebarAction} onClick={() => update({ sidebarCollapsed: !prefs.sidebarCollapsed })}>
      <span><Chevron size={16} aria-hidden="true" /></span>
    </Button>
    <nav id="workspace-nav" aria-label={t('library')} className="workspace-nav">
      <p className="nav-heading" aria-hidden="true">{t('library')}</p>
      {navItems.filter(item => user || item.name === 'public').map(({ name, icon: Icon }) => <Link key={name} to={`/library/${name}`} aria-current={inLibrary && scope === name ? 'page' : undefined} aria-label={t(scopeLabels[name])} title={prefs.sidebarCollapsed ? t(scopeLabels[name]) : undefined}>
        <Icon size={19} aria-hidden="true" /><span className={name === 'mine' ? 'desktop-name' : undefined}>{t(scopeLabels[name])}</span>{name === 'mine' && <span className="compact-name">{t('library')}</span>}
      </Link>)}
      <NavLink to={discoveryPath} aria-label={t('directory')} title={prefs.sidebarCollapsed ? t('directory') : undefined}><ListTree size={19} aria-hidden="true" /><span>{t('directory')}</span></NavLink>
      <Link className="mobile-settings" to="/settings" aria-current={settings ? 'page' : undefined}><Settings2 size={19} aria-hidden="true" /><span>{t('settings')}</span></Link>
    </nav>
    <div className="sidebar-footer">
      <NavLink to="/settings" aria-label={t('settings')} title={prefs.sidebarCollapsed ? t('settings') : undefined}><Settings2 size={18} aria-hidden="true" /><span>{t('settings')}</span></NavLink>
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
  const location = useLocation()
  const go = useNavigate()
  const [show, setShow] = useState(false)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<unknown>()
  const authDestination = safeNext(search.get('next'))
  const invitation = register ? new URLSearchParams(location.hash.slice(1)).get('invite') ?? search.get('code') : null
  const completing = register && search.get('oauth') === 'register'
  const pending = useResource<{ username: string; email: string }>(completing ? '/auth/oauth/register' : null)
  const challenge = !register && search.get('mfa') === 'totp'
  const title = completing ? 'completeProviderRegistration' : challenge ? 'twoFactorSignIn' : register ? 'signUp' : 'signIn'
  const help = completing ? 'confirmProviderProfile' : invitation ? 'invitedRegistration' : register ? 'registerPrompt' : 'signInPrompt'
  const failure = pending.error ?? error
  const status = failure instanceof Error && 'status' in failure ? failure.status : undefined
  const registrationClosed = register && !completing && session?.registration_policy === 'closed'
  const providerSignupNotice = session?.registration_policy === 'closed' ? 'registrationClosed'
    : session?.registration_policy === 'invitation_only' ? 'registrationInviteOnly' : 'providerSignupUnavailable'
  const showForm = !registrationClosed && (!completing || (pending.data && status !== 401 && status !== 403))

  async function beginProvider(name: string, invite: string) {
    setLoading(true)
    setError(undefined)
    try {
      const { authorization_url } = await api<{ authorization_url: string }>(`/auth/oauth/${encodeURIComponent(name)}/begin`, {
        method: 'POST', body: { invite },
      })
      const link = document.createElement('a')
      link.href = authorization_url
      link.referrerPolicy = 'no-referrer'
      link.click()
    } catch (failure) {
      setError(failure)
      setLoading(false)
    }
  }

  function onAuthenticated(user: User) {
    logged(user)
    go(authDestination, { replace: true })
  }

  async function authorize(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    setLoading(true)
    setError(undefined)
    const values = new FormData(event.currentTarget)
    try {
      let result: User | { mfa_required: true }
      if (completing) {
        result = await api<User>('/auth/oauth/register', {
          method: 'POST', body: { username: values.get('username'), email: values.get('email') },
        })
      } else {
        result = await api<User | { mfa_required: true }>(register ? '/auth/register' : '/auth/login', {
          method: 'POST', body: { username: values.get('username'), password: values.get('credential'), invite: invitation ?? undefined },
        })
      }
      if ('mfa_required' in result) {
        go(`/signin?${new URLSearchParams({ mfa: 'totp', next: authDestination })}`, { replace: true })
        return
      }
      onAuthenticated(result)
    } catch (failure) { setError(failure) } finally { setLoading(false) }
  }

  if (!session) return <div className="auth-screen"><Loading /></div>
  if (session.user) return <Navigate to={authDestination} replace />
  const next = search.get('next') ? `?${new URLSearchParams({ next: authDestination })}` : ''
  if (register && !completing && !registrationClosed && !session.registration_open && !invitation) return <Navigate to={`/signin${next}`} replace />
  const passkeyEnabled = 'passkey_enabled' in session && session.passkey_enabled === true
  return <main className="auth-screen" id="main-content">
    <div className="auth-toolbar"><Brand name={session.instance_name} logo={session.instance_logo} /><div className="cluster"><ThemeButton /><Button className="button" type="button" onClick={() => update({ lang: prefs.lang === 'en' ? 'zh' : 'en' })}>{prefs.lang === 'en' ? '简体中文' : 'English'}</Button></div></div>
    <section className="auth-form" aria-labelledby="auth-title">
      <div className="auth-mark" aria-hidden="true"><Code2 size={32} /></div>
      <h1 id="auth-title">{t(title)}</h1>
      {showForm && !challenge && <p>{t(help)}</p>}
      {registrationClosed && <p role="alert">{t('registrationClosed')}</p>}
      {!register && !challenge && search.get('oauth') === 'signup-unavailable' && <p role="alert">{t(providerSignupNotice)}</p>}
      {pending.loading && <Loading />}
      {showForm && !challenge && <form method="post" onSubmit={event => void authorize(event)}>
        {completing && pending.data ? <>
          <label className="field"><span>{t('username')}</span><Input name="username" autoComplete="username" autoCorrect="off" autoCapitalize="none" spellCheck={false} required minLength={2} maxLength={39} defaultValue={pending.data.username} /></label>
          <label className="field"><span>{t('providerEmailOptional')}</span><Input name="email" type="email" autoComplete="email" maxLength={254} defaultValue={pending.data.email} /></label>
        </> : <>
        <label className="field"><span>{t('username')}</span><Input name="username" autoComplete="username" autoCapitalize="off" required maxLength={64} /></label>
        <div className="field"><label htmlFor="auth-credential">{t('password')}</label><span className="credential-input">
          <Input id="auth-credential" name="credential" type={show ? 'text' : 'password'} autoComplete={register ? 'new-password' : 'current-password'} required minLength={register ? 8 : undefined} />
          <Button variant="ghost" shape="square" className="icon-button" type="button" onClick={() => setShow(value => !value)} title={t(show ? 'hidePassword' : 'showPassword')} aria-label={t(show ? 'hidePassword' : 'showPassword')}>{show ? <EyeOff size={18} aria-hidden="true" /> : <Eye size={18} aria-hidden="true" />}</Button>
        </span></div>
        </>}
        <Button variant="primary" type="submit" className="button primary" disabled={loading}>{t(loading ? 'loading' : completing ? 'signUp' : title)}<ArrowRight size={17} aria-hidden="true" /></Button>
      </form>}
      {failure != null && !registrationClosed && (register && status === 403 ? <p role="alert">{t(completing ? providerSignupNotice : 'registrationClosed')}</p>
        : completing && status === 401 ? <p role="alert">{t('providerSignupExpired')}</p>
        : completing && status === 409 ? <p role="alert">{t('providerSignupConflict')}</p>
        : <ErrorNote error={failure} />)}
      {challenge && <MfaForm onAuthenticated={onAuthenticated} />}
      {!register && !challenge && passkeyEnabled && <PasskeySignIn onAuthenticated={onAuthenticated} disabled={loading} />}
      {challenge && <p className="auth-other"><Link to={`/signin?${new URLSearchParams({ next: authDestination })}`}>{t('backToSignIn')}</Link></p>}
      {completing && <p className="auth-other"><Link to={`/signin${next}`}>{t('backToSignIn')}</Link></p>}
      {!challenge && !completing && (register || session.registration_open) && <p className="auth-other">{t(register ? 'existingAccount' : 'missingAccount')} <Link to={`${register ? '/signin' : '/signup'}${next}`}>{t(register ? 'signIn' : 'signUp')}</Link></p>}
      {!challenge && !completing && !registrationClosed && !!session.oauth_providers?.length && <div className="auth-providers">
        {session.oauth_providers.map(provider => {
          const label = t('providerSignIn').replace('{provider}', () => provider.label)
          return invitation
            ? <Button key={provider.name} className="button" type="button" disabled={loading} onClick={() => void beginProvider(provider.name, invitation)}>{label}<ArrowRight size={16} aria-hidden="true" /></Button>
            : <LinkButton key={provider.name} className="button" href={`/oauth/${encodeURIComponent(provider.name)}`}>{label}<ArrowRight size={16} aria-hidden="true" /></LinkButton>
        })}
      </div>}
    </section>
  </main>
}

function RequireUser({ user, children }: { user: User | null; children: ReactNode }) {
  const location = useLocation()
  return user ? children : <Navigate to={`/signin?next=${encodeURIComponent(location.pathname + location.search)}`} replace />
}

function App() {
  const { t, prefs } = usePreferences()
  const session = useResource<Session>('/session')
  const location = useLocation()
  const userDirectory = useMatch(`${discoveryPath}/users`)
  const search = new URLSearchParams(location.search)
  const routeScope = location.pathname.match(/^\/library\/([^/]+)/)?.[1]
  const scope = libraryScope(routeScope ?? search.get('scope'), session.data)
  const user = session.data?.user ?? null
  const settings = location.pathname.startsWith('/settings')

  useEffect(() => { window.scrollTo(0, 0) }, [location.pathname])
  useEffect(() => {
    document.title = session.data?.instance_name || 'Nibble'
    const icon = document.querySelector<HTMLLinkElement>('link[rel="icon"]')
    if (icon) icon.href = session.data?.instance_logo || '/nibble.png'
  }, [session.data?.instance_name, session.data?.instance_logo])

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

  if (session.data?.require_login && !user && !settings) return <Navigate to={`/signin?next=${encodeURIComponent(location.pathname + location.search + location.hash)}`} replace />

  return <div className="app-shell">
    <a className="skip-link" href="#main-content">{t('skip')}</a>
    <Header user={user} onLogout={logout} scope={scope} searchValue={userDirectory ? '' : search.get('q') ?? ''} name={session.data?.instance_name} logo={session.data?.instance_logo} />
    <div className={`app-grid${settings ? ' settings-active' : ''}${prefs.sidebarCollapsed ? ' sidebar-collapsed' : ''}`}>
      <Sidebar session={session.data} scope={scope} settings={settings} />
      <main id="main-content" className="app-main" tabIndex={-1}>
        {session.loading && !session.data ? <Loading /> : <Suspense fallback={<Loading />}><Routes>
          <Route path="/" element={<Library session={session.data} />} />
          <Route path="/library/:scope" element={<Library session={session.data} />} />
          <Route path={`${discoveryPath}/:section?`} element={<Discovery />} />
          <Route path={`${discoveryPath}/users/:username/:section?`} element={<UserDiscovery />} />
          <Route path="/gists/:id" element={<Library session={session.data} />} />
          <Route path="/gists/:id/stars" element={<GistDiscovery kind="stars" />} />
          <Route path="/gists/:id/forks" element={<GistDiscovery kind="forks" />} />
          <Route path="/gists/:id/edit" element={<RequireUser user={user}><Editor username={user?.username} allowUpload={session.data?.upload_enabled} /></RequireUser>} />
          <Route path="/new" element={<RequireUser user={user}><Editor username={user?.username} allowUpload={session.data?.upload_enabled} /></RequireUser>} />
          <Route path="/settings" element={<Settings session={session.data} onUser={setUser} refresh={session.refresh} />} />
          <Route path="/settings/:page" element={<Settings session={session.data} onUser={setUser} refresh={session.refresh} />} />
          <Route path="*" element={<Empty icon={<Search size={26} />} title={t('notFound')}><ButtonLink className="button" to="/">{t('back')}</ButtonLink></Empty>} />
        </Routes></Suspense>}
      </main>
    </div>
    {session.data?.ai_enabled && <Suspense fallback={null}><Assistant /></Suspense>}
  </div>
}

function RoutedApp() {
  const { pathname, search } = useLocation()
  return <PreferenceProvider embeddedSearch={pathname.startsWith('/embed/') ? search : undefined}><App /></PreferenceProvider>
}

const root = document.getElementById('root')
if (root) {
  const share = isShareDocument(location.pathname) ? shareRequest(location) : undefined
  createRoot(root).render(<StrictMode>{share
    ? <PreferenceProvider><SharePage request={share} /></PreferenceProvider>
    : <BrowserRouter><RoutedApp /></BrowserRouter>}
  </StrictMode>)
}
