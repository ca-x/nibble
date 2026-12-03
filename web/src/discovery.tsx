import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { Select } from '@cloudflare/kumo/components/select'
import { ArrowLeft, ChevronLeft, ChevronRight, FileCode2, GitFork, Hash, Search, Star, Users } from 'lucide-react'
import { useEffect, useRef } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { Link, NavLink, useParams, useSearchParams } from 'react-router-dom'
import { ApiError, gistApi, preferredName } from './api'
import type { GistListing, GistSummary } from './api'
import { usePreferences } from './preferences'
import { Avatar, ButtonLink, Empty, ErrorNote, Loading, useResource } from './ui'
import './discovery.css'

type UserIdentity = { username: string; display_name: string }
type UserCard = UserIdentity & { created_at: string; gist_count: number }
type UserProfile = UserCard & { stars_count: number; forks_count: number }
type Topic = { topic: string; count: number }
type Activity = 'stars' | 'forks'
type UserSection = 'profile' | Activity
type Page = { total: number }

const pageSize = { users: 10, topics: 20, stars: 30, forks: 10, gists: 24 }
const publicSections = ['all', 'users', 'topics', 'stars', 'forks'] as const
export const discoveryPath = '/gists/discover'

const copy = {
  en: {
    all: 'Public snippets', users: 'Users', topics: 'Topics', stars: 'Recently starred', forks: 'Recently forked',
    profile: 'Snippets', userStars: 'Starred', userForks: 'Forks',
    searchUsers: 'Search names or usernames', search: 'Search', sort: 'Sort', joined: 'Joined',
    nameAsc: 'Username A to Z', nameDesc: 'Username Z to A', joinedDesc: 'Newest accounts', joinedAsc: 'Oldest accounts',
    createdDesc: 'Newest snippets', createdAsc: 'Oldest snippets', updatedDesc: 'Recently updated', updatedAsc: 'Least recently updated',
    noUsers: 'No users found', noTopics: 'No topics found', noGists: 'No snippets found',
    noStars: 'No visible stargazers', noForks: 'No visible forks', noPage: 'There are no results on this page.',
    backToSnippet: 'Back to snippet', backToTopics: 'Back to topics',
    snippets: (count: number) => `${count.toLocaleString('en')} ${count === 1 ? 'snippet' : 'snippets'}`,
    page: (current: number, total: number) => `Page ${current.toLocaleString('en')} of ${total.toLocaleString('en')}`,
  },
  zh: {
    all: '公开片段', users: '用户', topics: '话题', stars: '最近获收藏', forks: '最近获派生',
    profile: '片段', userStars: '收藏', userForks: '派生',
    searchUsers: '搜索昵称或用户名', search: '搜索', sort: '排序', joined: '加入于',
    nameAsc: '用户名 A 到 Z', nameDesc: '用户名 Z 到 A', joinedDesc: '最近加入', joinedAsc: '最早加入',
    createdDesc: '最近创建', createdAsc: '最早创建', updatedDesc: '最近更新', updatedAsc: '最早更新',
    noUsers: '未找到用户', noTopics: '未找到话题', noGists: '未找到片段',
    noStars: '暂无可见的收藏者', noForks: '暂无可见的派生片段', noPage: '此页没有结果。',
    backToSnippet: '返回片段', backToTopics: '返回话题',
    snippets: (count: number) => `${count.toLocaleString('zh-CN')} 个片段`,
    page: (current: number, total: number) => `第 ${current.toLocaleString('zh-CN')} 页，共 ${total.toLocaleString('zh-CN')} 页`,
  },
}

export function userPath(username: string, section: UserSection = 'profile') {
  return `${discoveryPath}/users/${encodeURIComponent(username)}${section === 'profile' ? '' : `/${section}`}`
}

function readPage(search: URLSearchParams) {
  const value = Number(search.get('page'))
  return Number.isSafeInteger(value) && value > 0 ? value : 1
}

function toPage(search: URLSearchParams, page: number) {
  const next = new URLSearchParams(search)
  if (page > 1) next.set('page', String(page))
  else next.delete('page')
  return { search: next.toString() }
}

function updateFilters(search: URLSearchParams, values: Record<string, string>) {
  const next = new URLSearchParams(search)
  next.delete('page')
  for (const [name, value] of Object.entries(values)) {
    if (value) next.set(name, value)
    else next.delete(name)
  }
  return next
}

type ResultStatus = { data?: Page; error?: unknown; loading: boolean; refresh: () => void }

function Results({ request, perPage, title, empty, items }: {
  request: ResultStatus; perPage: number; title: string; empty: ReactNode; items: ReactNode[]
}) {
  const { lang, t } = usePreferences()
  const [search] = useSearchParams()
  const query = search.toString()
  const page = readPage(search)
  const pages = Math.max(1, Math.ceil((request.data?.total ?? 0) / perPage))
  const results = useRef<HTMLElement>(null)
  const previousQuery = useRef(query)
  useEffect(() => {
    if (query === previousQuery.current) return
    previousQuery.current = query
    if (document.activeElement === document.body) results.current?.focus()
  }, [query])

  return <section className="discovery-results" ref={results} tabIndex={-1} aria-label={title}>
    {request.error != null && <ErrorNote error={request.error} retry={request.refresh} />}
    {request.loading && !request.data && <Loading />}
    {request.data && <>
      {items.length > 0 ? <ul className="discovery-list" role="list">{items}</ul> : page === 1 ? empty : <p className="discovery-empty-page">{copy[lang].noPage}</p>}
      {(page > 1 || pages > 1) && <nav className="discovery-pagination" aria-label={title}>
        {page > 1 && <ButtonLink className="button" to={toPage(search, Math.min(page - 1, pages))}><ChevronLeft size={16} aria-hidden="true" />{t('previous')}</ButtonLink>}
        <span aria-live="polite">{copy[lang].page(page, pages)}</span>
        {page < pages && <ButtonLink className="button" to={toPage(search, page + 1)}>{t('next')}<ChevronRight size={16} aria-hidden="true" /></ButtonLink>}
      </nav>}
    </>}
  </section>
}

function DirectoryNav({ label, links }: { label: string; links: Array<{ to: string; label: string; count?: number }> }) {
  const { lang } = usePreferences()
  return <nav className="discovery-nav" aria-label={label}>
    <ul>{links.map(item => <li key={item.to}>
      <NavLink to={item.to} end>{item.label}{item.count !== undefined && <span className="discovery-count">{item.count.toLocaleString(lang === 'zh' ? 'zh-CN' : 'en')}</span>}</NavLink>
    </li>)}</ul>
  </nav>
}

function Identity({ user }: { user: UserIdentity }) {
  const displayName = preferredName(user.username, user.display_name)
  return <><Avatar username={user.username} /><span className="discovery-label">
    <strong>{displayName}</strong>
    {displayName !== user.username && <span className="discovery-secondary">@{user.username}</span>}
  </span></>
}

function UserDirectory() {
  const { lang, date } = usePreferences()
  const text = copy[lang]
  const [search, setSearch] = useSearchParams()
  const query = search.get('q')?.trim() ?? ''
  const sort = search.get('sort') === 'joined' ? 'joined' : 'username'
  const order = search.get('order') === 'desc' ? 'desc' : 'asc'
  const page = readPage(search)
  const params = new URLSearchParams({ sort, order })
  if (query) params.set('q', query)
  if (page > 1) params.set('page', String(page))
  const request = useResource<Page & { users: UserCard[] }>(`/discovery/users?${params}`)

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const value = new FormData(event.currentTarget).get('q')
    setSearch(updateFilters(search, { q: typeof value === 'string' ? value.trim() : '' }))
  }

  return <>
    <div className="discovery-toolbar">
      <form onSubmit={submit} role="search" aria-label={text.searchUsers}>
        <Input key={query} name="q" type="search" defaultValue={query} maxLength={200} placeholder={text.searchUsers} aria-label={text.searchUsers} />
        <Button type="submit" className="button"><Search size={16} aria-hidden="true" />{text.search}</Button>
      </form>
      <Select className="discovery-sort" aria-label={text.sort} value={`${sort}:${order}`}
        items={{ 'username:asc': text.nameAsc, 'username:desc': text.nameDesc, 'joined:desc': text.joinedDesc, 'joined:asc': text.joinedAsc }}
        onValueChange={value => {
          if (!value) return
          const [nextSort, nextOrder] = value.split(':')
          setSearch(updateFilters(search, { sort: nextSort, order: nextOrder }))
        }} />
    </div>
    <Results request={request} title={text.users} perPage={pageSize.users} empty={<Empty icon={<Users size={23} />} title={text.noUsers} />}
      items={(request.data?.users ?? []).map(user => <li key={user.username}>
        <Link to={userPath(user.username)} className="discovery-row">
          <span className="discovery-identity"><Identity user={user} /></span>
          <span className="discovery-secondary"><time dateTime={user.created_at}>{text.joined} {date(user.created_at)}</time></span>
          <span className="discovery-count">{text.snippets(user.gist_count)}</span>
        </Link>
      </li>)} />
  </>
}

function TopicDirectory() {
  const { lang } = usePreferences()
  const text = copy[lang]
  const [search] = useSearchParams()
  const request = useResource<Page & { topics: Topic[] }>(`/discovery/topics?page=${readPage(search)}`)
  return <Results request={request} title={text.topics} perPage={pageSize.topics} empty={<Empty icon={<Hash size={23} />} title={text.noTopics} />}
    items={(request.data?.topics ?? []).map(({ topic, count }) => <li key={topic}>
      <Link to={{ search: new URLSearchParams({ topic }).toString() }} className="discovery-row">
        <span className="discovery-identity"><Hash size={17} aria-hidden="true" /><strong>{topic}</strong></span>
        <span className="discovery-count">{text.snippets(count)}</span>
      </Link>
    </li>)} />
}

function SnippetItem({ gist }: { gist: GistSummary }) {
  const { date, t, lang } = usePreferences()
  const count = (value: number) => value.toLocaleString(lang === 'zh' ? 'zh-CN' : 'en')
  const path = `/gists/${encodeURIComponent(gist.id)}`
  const owner = preferredName(gist.owner, gist.owner_display_name)
  return <article className="discovery-gist">
    <div className="discovery-identity">
      <FileCode2 size={17} aria-hidden="true" />
      <h2><Link to={path}>{gist.title}</Link></h2>
    </div>
    {gist.description && <p>{gist.description}</p>}
    <div className="discovery-meta">
      {gist.owner_profile_visible === false ? <span>{owner}</span> : <Link to={userPath(gist.owner)}>{owner}</Link>}
      <time dateTime={gist.updated_at}>{date(gist.updated_at)}</time>
      {gist.archived && <span>{t('archived')}</span>}
      <Link to={`${path}/stars`} aria-label={`${t('stargazers')} (${count(gist.stars)})`}><Star size={15} aria-hidden="true" />{count(gist.stars)}</Link>
      <Link to={`${path}/forks`} aria-label={`${t('forked')} (${count(gist.forks)})`}><GitFork size={15} aria-hidden="true" />{count(gist.forks)}</Link>
    </div>
  </article>
}

function SnippetFeed({ scope, username, topic, title }: { scope: 'public' | 'topics' | UserSection; username?: string; topic?: string; title: string }) {
  const { lang } = usePreferences()
  const text = copy[lang]
  const [search, setSearch] = useSearchParams()
  const sort = search.get('sort') === 'updated' ? 'updated' : 'created'
  const order = search.get('order') === 'asc' ? 'asc' : 'desc'
  const params = new URLSearchParams({ scope, page: String(readPage(search)) })
  if (username) {
    params.set('user', username)
    params.set('sort', sort)
    params.set('order', order)
  }
  if (topic) params.set('topic', topic)
  const request = useResource<GistListing>(`/gists?${params}`)
  return <>
    {username && <div className="discovery-toolbar">
      <Select className="discovery-sort" aria-label={text.sort} value={`${sort}:${order}`}
        items={{ 'created:desc': text.createdDesc, 'created:asc': text.createdAsc, 'updated:desc': text.updatedDesc, 'updated:asc': text.updatedAsc }}
        onValueChange={value => {
          if (!value) return
          const [nextSort, nextOrder] = value.split(':')
          setSearch(updateFilters(search, { sort: nextSort, order: nextOrder }))
        }} />
    </div>}
    <Results request={request} title={title} perPage={pageSize.gists} empty={<Empty icon={<FileCode2 size={23} />} title={text.noGists} />}
      items={(request.data?.gists ?? []).map(gist => <li key={gist.id}><SnippetItem gist={gist} /></li>)} />
  </>
}

export function Discovery() {
  const { lang, t } = usePreferences()
  const text = copy[lang]
  const { section } = useParams()
  const [search] = useSearchParams()
  const active = publicSections.find(item => item === (section ?? 'all'))
  if (!active) return <Empty icon={<Search size={23} />} title={t('notFound')} />
  const topic = active === 'topics' ? search.get('topic')?.trim() : undefined
  return <div className="discovery-screen page-width">
    <h1>{topic || text[active]}</h1>
    <DirectoryNav label={t('directory')} links={publicSections.map(item => ({ to: item === 'all' ? discoveryPath : `${discoveryPath}/${item}`, label: text[item] }))} />
    {active === 'users' ? <UserDirectory /> : active === 'topics' && !topic ? <TopicDirectory /> : <>
      {topic && <ButtonLink className="button discovery-back" variant="ghost" to={`${discoveryPath}/topics`}><ArrowLeft size={16} aria-hidden="true" />{text.backToTopics}</ButtonLink>}
      <SnippetFeed scope={topic ? 'topics' : active === 'stars' || active === 'forks' ? active : 'public'} topic={topic} title={topic || text[active]} />
    </>}
  </div>
}

export function UserDiscovery() {
  const { lang, date, t } = usePreferences()
  const text = copy[lang]
  const { username, section } = useParams()
  const profile = useResource<UserProfile>(username ? `/discovery/users/${encodeURIComponent(username)}` : null)
  const active = section === 'stars' || section === 'forks' ? section : 'profile'
  if (!username || (profile.error instanceof ApiError && profile.error.status === 404)) return <Empty icon={<Users size={23} />} title={t('notFound')} />
  if (profile.error != null) return <ErrorNote error={profile.error} retry={profile.refresh} />
  const user = profile.data
  if (!user) return <Loading />
  const displayName = preferredName(user.username, user.display_name)
  const label = active === 'stars' ? text.userStars : active === 'forks' ? text.userForks : text.profile
  return <div className="discovery-screen page-width">
    <header className="discovery-profile">
      <Avatar username={user.username} />
      <div>
        <h1>{displayName}</h1>
        <p className="discovery-secondary">@{user.username} · <time dateTime={user.created_at}>{text.joined} {date(user.created_at)}</time></p>
      </div>
    </header>
    <DirectoryNav label={displayName} links={[
      { to: userPath(user.username), label: text.profile, count: user.gist_count },
      { to: userPath(user.username, 'stars'), label: text.userStars, count: user.stars_count },
      { to: userPath(user.username, 'forks'), label: text.userForks, count: user.forks_count },
    ]} />
    <SnippetFeed scope={active} username={user.username} title={label} />
  </div>
}

export function GistDiscovery({ kind }: { kind: Activity }) {
  const { lang, t } = usePreferences()
  const text = copy[lang]
  const { id } = useParams()
  const source = useResource<GistSummary>(id ? gistApi(id) : null)
  const [search] = useSearchParams()
  const path = id ? `/discovery${gistApi(id)}/${kind}?page=${readPage(search)}` : null
  const stargazers = useResource<Page & { users: UserIdentity[] }>(kind === 'stars' ? path : null)
  const forks = useResource<GistListing>(kind === 'forks' ? path : null)
  if (!id) return <Empty icon={<FileCode2 size={23} />} title={t('notFound')} />
  const sourcePath = `/gists/${encodeURIComponent(id)}`
  const title = t(kind === 'stars' ? 'stargazers' : 'forked')
  return <div className="discovery-screen page-width">
    <ButtonLink className="button discovery-back" variant="ghost" to={sourcePath}><ArrowLeft size={16} aria-hidden="true" />{text.backToSnippet}</ButtonLink>
    <header className="discovery-gist-head">
      {source.data && <Link to={sourcePath}>{source.data.title}</Link>}
      <h1>{title}</h1>
    </header>
    <DirectoryNav label={source.data?.title || t('library')} links={[
      { to: `${sourcePath}/stars`, label: t('stargazers') },
      { to: `${sourcePath}/forks`, label: t('forked') },
    ]} />
    {kind === 'stars' ? <Results request={stargazers} title={title} perPage={pageSize.stars} empty={<Empty icon={<Star size={23} />} title={text.noStars} />}
      items={(stargazers.data?.users ?? []).map(user => <li key={user.username}>
        <Link to={userPath(user.username)} className="discovery-row discovery-identity"><Identity user={user} /></Link>
      </li>)} /> : <Results request={forks} title={title} perPage={pageSize.forks} empty={<Empty icon={<GitFork size={23} />} title={text.noForks} />}
      items={(forks.data?.gists ?? []).map(gist => <li key={gist.id}><SnippetItem gist={gist} /></li>)} />}
  </div>
}
