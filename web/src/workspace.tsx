import { DropdownMenu } from '@cloudflare/kumo/components/dropdown'
import { Button } from '@cloudflare/kumo/components/button'
import { Archive, ArrowLeft, ArrowUpRight, ChevronDown, ChevronLeft, ChevronRight, Clipboard, Code2, Copy, Download, FileCode2, GitCommitHorizontal, GitFork, History, LibraryBig, Link2, LockKeyhole, MessageSquare, MoreHorizontal, Pencil, Plus, Search, Star, Trash2 } from 'lucide-react'
import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import type { FormEvent, RefObject } from 'react'
import { Link, useLocation, useNavigate, useParams, useSearchParams } from 'react-router-dom'
import { api, archiveUrl, gistApi, preferredName } from './api'
import { EmbedDialog } from './embed'
import { GitLabLinkDialog } from './gitlab-settings'
import type { Comment, Gist, GistInput, GistListing, GistSummary, GitHubStatus, GitLabLink, GitLabStatus, Revision, RevisionDiff, Scope, SearchMatch, Session } from './api'
import { CodeBlock } from './code-block'
import { userPath } from './discovery'
import { BinaryPanel, FileCode, FilePanel, filePreviewKind, filenameLanguage } from './files'
import { applyTaskChange } from './markdown-task'
import type { TaskChange } from './markdown-task'
import { usePreferences } from './preferences'
import { CreateShareDialog } from './share-settings'
import type { Message } from './preferences'
import { ButtonLink, Avatar, ConfirmDialog, copyText, downloadFile, Empty, ErrorNote, Loading, Notice, useResource, VisibilityLabel } from './ui'
import type { ConfirmAction } from './ui'

export const scopeLabels = { mine: 'my', public: 'explore', starred: 'starred', forked: 'forked' } as const
const defaultCount = 24

export function libraryScope(scope: string | null | undefined, session: Session | undefined): Scope {
  return scope === 'mine' || scope === 'public' || scope === 'starred' || scope === 'forked'
    ? scope
    : session?.user ? 'mine' : 'public'
}

function SnippetRow({ gist, href, selected, preview }: { gist: GistSummary; href: string; selected: boolean; preview: boolean }) {
  const { t, date } = usePreferences()
  const language = filenameLanguage(gist.preview_filename)
  const author = preferredName(gist.owner, gist.owner_display_name)
  return <Link className={`snippet-row${selected || preview ? ' selected' : ''}`} to={href} aria-current={selected ? 'page' : undefined}>
    <div className="snippet-title"><FileCode2 size={17} aria-hidden="true" /><span>{gist.title}</span>
      {gist.visibility !== 'public' && (gist.visibility === 'private' ? <LockKeyhole size={14} aria-label={t('private')} /> : <Link2 size={14} aria-label={t('unlisted')} />)}
    </div>
    <p>{gist.description || gist.preview_filename || author}</p>
    <div className="snippet-meta">
      {language ? <span><i className={`language-dot language-dot--${language.color}`} aria-hidden="true" />{language.name}</span> : <span>{author}</span>}
      <time dateTime={gist.updated_at}>{date(gist.updated_at)}</time>
      {gist.archived && <Archive size={14} aria-label={t('archived')} />}
    </div>
  </Link>
}

function SearchMatches({ gist, matches, detailQuery, selected }: { gist: GistSummary; matches: SearchMatch[]; detailQuery: URLSearchParams; selected: boolean }) {
  const [current] = useSearchParams()
  return <ul className="snippet-matches">
    {matches.map(({ filename, line, end_line, preview }) => {
      const params = new URLSearchParams(detailQuery)
      if (gist.revision) params.set('revision', gist.revision)
      params.set('file', filename)
      if (line !== null) params.set('line', String(line))
      const active = selected && current.get('revision') === gist.revision && current.get('file') === filename
        && current.get('line') === (line === null ? null : String(line))
      return <li key={`${line ?? ''}:${end_line ?? ''}:${filename}:${preview}`}>
        <Link to={`/gists/${encodeURIComponent(gist.id)}?${params}`} aria-current={active ? 'location' : undefined}>
          <span className="snippet-match-location"><FileCode2 size={14} aria-hidden="true" /><span>{filename}</span>{line !== null && <span className="snippet-match-line">:{line}{end_line && end_line > line ? `–${end_line}` : ''}</span>}</span>
          {preview && <code>{preview}</code>}
        </Link>
      </li>
    })}
  </ul>
}

const compactLibrary = window.matchMedia('(max-width: 57rem)')
function watchLayout(update: () => void) {
  compactLibrary.addEventListener('change', update)
  return () => compactLibrary.removeEventListener('change', update)
}

// Only render the authorized list excerpt here. Do not load Git, grammars or rich previews on hover.
function SnippetPreview({ gist, href }: { gist: GistSummary; href: string }) {
  const { t, time } = usePreferences()
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState<unknown>()
  const filename = gist.preview_filename
  const content = gist.preview
  // The server projects the first 900 Unicode scalars. At the limit, assume truncation.
  const partial = content && Array.from(content).length >= 900
  return <article className="detail-screen snippet-preview">
    <header className="detail-head">
      <div className="detail-main">
        <div className="detail-owner"><Avatar username={gist.owner} small />{preferredName(gist.owner, gist.owner_display_name)}</div>
        <h2>{gist.title}</h2>
        {gist.description && <p className="detail-description">{gist.description}</p>}
      </div>
      <ButtonLink variant="primary" className="button primary" to={href}>{t('openSnippet')}<ChevronRight size={16} aria-hidden="true" /></ButtonLink>
    </header>
    <div className="detail-meta">
      <VisibilityLabel visibility={gist.visibility} archived={gist.archived} />
      <time dateTime={gist.updated_at}>{t('updated')} {time(gist.updated_at)}</time>
      {gist.topics.map(topic => <span key={topic}>#{topic}</span>)}
    </div>
    <div className="preview-caption">{t('preview')}<span>{t('files')} · {gist.file_count}</span></div>
    <section className="file-panel">
      {filename && <div className="file-bar">
        <h3><FileCode2 size={17} aria-hidden="true" /><span>{filename}</span></h3>
        {partial ? <span>{t('startOnly')}</span> : content && <Button size="sm" variant="ghost" className="button subtle small" onClick={async () => {
          setError(undefined)
          try { await copyText(content); setCopied(true) } catch (failure) { setError(failure) }
        }}><Copy size={15} aria-hidden="true" /><span role="status">{t(copied ? 'copied' : 'copy')}</span></Button>}
      </div>}
      {error != null && <ErrorNote error={error} />}
      {filename && content ? <FileCode plain filename={filename} content={content} /> : <p className="file-empty">{t('noExcerpt')}</p>}
    </section>
    <footer><kbd>↑</kbd><kbd>↓</kbd>{t('switchPreview')}<kbd>Enter</kbd>{t('openSnippet')}</footer>
  </article>
}

export function Library({ session }: { session: Session | undefined }) {
  const { t, lang } = usePreferences()
  const { id, scope: routeScope } = useParams()
  const [search, setSearch] = useSearchParams()
  const scope = libraryScope(routeScope ?? search.get('scope'), session)
  const query = search.get('q')?.trim() || ''
  const order = search.get('sort') || (query ? 'relevance' : 'recent')
  const topic = search.get('topic') || ''
  const owner = search.get('owner') || ''
  const page = Math.max(1, Number.parseInt(search.get('page') || '1', 10) || 1)
  const filters = new URLSearchParams({ scope, page: page.toString() })
  if (query) filters.set('query', query)
  if (topic) filters.set('topic', topic)
  if (owner) filters.set('owner', owner)
  if (order !== 'relevance' && (query || order !== 'recent')) filters.set('sort', order)
  const compact = useSyncExternalStore(watchLayout, () => compactLibrary.matches)
  const list = useResource<GistListing>(compact && id ? null : `/gists?${filters}`)
  const listData = list.data?.gists ?? []
  const [previewId, setPreviewId] = useState<string>()
  const listRef = useRef<HTMLUListElement>(null)
  // Passing over other rows on the way to Copy should not swap the preview.
  const hoverTimer = useRef<number | undefined>(undefined)
  useEffect(() => () => window.clearTimeout(hoverTimer.current), [list.data, compact, id])
  useEffect(() => {
    if (compact || id) return
    function startPreview(event: KeyboardEvent) {
      if (event.target !== document.body || event.altKey || event.ctrlKey || event.metaKey) return
      const row = listRef.current?.querySelector<HTMLAnchorElement>('.snippet-row.selected')
      if (!row) return
      if (event.key === 'Enter') row.click()
      else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault()
        const sibling = event.key === 'ArrowDown' ? row.parentElement?.nextElementSibling : row.parentElement?.previousElementSibling
        ;(sibling?.querySelector<HTMLAnchorElement>('.snippet-row') ?? row).focus()
      }
    }
    document.addEventListener('keydown', startPreview)
    return () => document.removeEventListener('keydown', startPreview)
  }, [compact, id])
  const preview = compact || id ? undefined : listData.find(row => row.id === previewId) ?? listData[0]
  const searchMode = query ? list.data?.search_mode : undefined
  const searchPending = searchMode === 'indexing' || searchMode === 'refreshing'
  const { refresh: refreshSearch, loading: searchLoading } = list
  useEffect(() => {
    if (!searchPending || searchLoading || list.error) return
    const timer = window.setTimeout(refreshSearch, searchMode === 'refreshing' ? 750 : 3000)
    return () => window.clearTimeout(timer)
  }, [searchPending, searchLoading, searchMode, refreshSearch, list.error])
  const emptyMessage = scope === 'mine' ? 'noMyHelp' : scope === 'starred' ? 'noStarsHelp' : scope === 'forked' ? 'noForksHelp' : 'noPublicHelp'
  const ListHeading = id ? 'h2' : 'h1'
  const listQuery = new URLSearchParams(search)
  listQuery.delete('scope')
  listQuery.delete('tab')
  listQuery.delete('revision')
  listQuery.delete('view')
  listQuery.delete('file')
  listQuery.delete('line')
  const gotoList = `/library/${scope}${listQuery.size ? `?${listQuery}` : ''}`
  const detailQuery = new URLSearchParams(listQuery)
  detailQuery.set('scope', scope)
  const topics = [...new Set([...(topic ? [topic] : []), ...(list.data?.gists ?? []).flatMap(gist => gist.topics)])].sort((a, b) => a.localeCompare(b))

  function setFilter(key: 'page' | 'topic' | 'sort', value: string) {
    const next = new URLSearchParams(search)
    if (value) next.set(key, value)
    else next.delete(key)
    if (key !== 'page') next.delete('page')
    setSearch(next)
  }

  return <div className={`library${id ? ' library-open' : ''}`}>
    <section className="library-list" aria-labelledby="list-title">
      <div className="list-head">
        <ListHeading id="list-title">{t(scopeLabels[scope])}</ListHeading>
        {list.data && <span className="list-count">{list.data.total.toLocaleString(lang === 'zh' ? 'zh-CN' : 'en')}</span>}
      </div>
      <div className="list-filters">
        <label className="filter-select">
          <span className="sr-only">{t('sort')}</span>
          <select value={order} onChange={event => setFilter('sort', event.target.value === (query ? 'relevance' : 'recent') ? '' : event.target.value)}>
            {query && <option value="relevance">{t('relevance')}</option>}
            <option value="recent">{t('newest')}</option><option value="oldest">{t('oldest')}</option><option value="name">{t('nameSort')}</option>
          </select>
          <ChevronDown size={14} aria-hidden="true" />
        </label>
        {topics.length > 0 && <label className="filter-select">
          <span className="sr-only">{t('topics')}</span>
          <select value={topic} onChange={event => setFilter('topic', event.target.value)}>
            <option value="">{t('allTopics')}</option>{topics.map(label => <option key={label} value={label}>{label}</option>)}
          </select>
          <ChevronDown size={14} aria-hidden="true" />
        </label>}
      </div>
      {owner && list.data && <p className="search-label">{t('ownerSnippets')} {preferredName(owner, listData[0]?.owner_display_name)}</p>}
      {query && <p className="search-label"><Search size={14} aria-hidden="true" /> {query}</p>}
      <div role="status">
        {searchMode && searchMode !== 'keyword' && <p className="search-label">
          {t(searchMode === 'hybrid' ? 'hybridSearch' : searchMode === 'indexing' ? 'searchIndexing' : searchMode === 'refreshing' ? 'searchRefreshing' : 'searchUnavailable')}
        </p>}
      </div>
      {list.error != null && <ErrorNote error={list.error} retry={list.refresh} />}
      {list.loading && !list.data && <Loading />}
      {list.data && !searchPending && !listData.length && <Empty icon={query || topic ? <Search size={23} /> : <LibraryBig size={23} />} title={t(query || topic ? 'noSearch' : 'noSnippets')}>
        <p>{t(query || topic ? 'noSearchHelp' : emptyMessage)}</p>
        {scope === 'mine' && session?.user && !query && !topic && <ButtonLink variant="primary" className="button primary" to="/new"><Plus size={16} aria-hidden="true" />{t('new')}</ButtonLink>}
      </Empty>}
      {listData.length > 0 && <ul className="snippet-list" ref={listRef} onKeyDown={event => {
        if (event.altKey || event.ctrlKey || event.metaKey || !['ArrowDown', 'ArrowUp'].includes(event.key)) return
        const links = Array.from(event.currentTarget.querySelectorAll('a'))
        const index = links.indexOf(event.target as HTMLAnchorElement)
        if (index < 0) return
        event.preventDefault()
        if (index === 0 && event.key === 'ArrowUp') document.querySelector<HTMLInputElement>('.app-search input')?.focus()
        else links[index + (event.key === 'ArrowDown' ? 1 : -1)]?.focus()
      }}>
        {listData.map(gist => <li key={gist.id} onFocus={() => {
          window.clearTimeout(hoverTimer.current)
          if (preview) setPreviewId(gist.id)
        }} onPointerEnter={event => {
          if (preview && event.pointerType === 'mouse') {
            hoverTimer.current = window.setTimeout(() => setPreviewId(gist.id), 120)
          }
        }} onPointerLeave={() => window.clearTimeout(hoverTimer.current)}>
          <SnippetRow gist={gist} preview={preview === gist} href={`/gists/${encodeURIComponent(gist.id)}?${detailQuery}`} selected={id === gist.id} />
          {gist.matches && gist.matches.length > 0 && <SearchMatches gist={gist} matches={gist.matches} detailQuery={detailQuery} selected={id === gist.id} />}
        </li>)}
      </ul>}
      {list.data && searchMode !== 'refreshing' && (page > 1 || list.data.total > defaultCount) && <nav className="pagination" aria-label={t('library')}>
        <Button variant="ghost" shape="square" className="icon-button" title={t('previous')} aria-label={t('previous')} onClick={() => setFilter('page', String(page - 1))} disabled={page <= 1}><ChevronLeft size={18} aria-hidden="true" /></Button>
        <span>{page}</span>
        <Button variant="ghost" shape="square" className="icon-button" title={t('next')} aria-label={t('next')} onClick={() => setFilter('page', String(page + 1))} disabled={list.data.total <= page * defaultCount}><ChevronRight size={18} aria-hidden="true" /></Button>
      </nav>}
    </section>
    <section className="library-detail" aria-label={t('files')}>
      {id ? <SnippetDetail key={id} id={id} session={session} back={gotoList} reloadList={list.refresh} /> : preview && <SnippetPreview key={`${preview.id}:${preview.revision}`} gist={preview} href={`/gists/${encodeURIComponent(preview.id)}?${detailQuery}`} />}
    </section>
  </div>
}

type DetailTab = 'files' | 'history' | 'discussion'

function tabName(value: string | null): DetailTab {
  return value === 'history' || value === 'discussion' ? value : 'files'
}

function detailSearch(search: URLSearchParams, tab: DetailTab, revision?: string) {
  const next = new URLSearchParams(search)
  next.delete('file')
  next.delete('line')
  if (tab === 'files') next.delete('tab')
  else next.set('tab', tab)
  if (revision) next.set('revision', revision)
  else next.delete('revision')
  if (tab === 'history' && revision) next.set('view', 'diff')
  else next.delete('view')
  return next
}

function SnippetDetail({ id, session, back, reloadList }: { id: string; session: Session | undefined; back: string; reloadList: () => void }) {
  const { t, time } = usePreferences()
  const [search, setSearch] = useSearchParams()
  const { key: locationKey } = useLocation()
  const navigate = useNavigate()
  const [notice, setNotice] = useState<Message>()
  const [error, setError] = useState<unknown>()
  const [saving, setSaving] = useState(false)
  const [taskEdit, setTaskEdit] = useState<{ filename: string; content: string }>()
  const actionInFlight = useRef(false)
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const [embed, setEmbed] = useState(false)
  const [shareOpen, setShareOpen] = useState(false)
  const [gitlabRecovery, setGitlabRecovery] = useState(false)
  const more = useRef<HTMLButtonElement>(null)
  const activeTab = useRef<HTMLButtonElement>(null)
  const diffHeading = useRef<HTMLHeadingElement>(null)
  const path = gistApi(id)
  const current = useResource<Gist>(path)
  const gist = current.data
  const historyEnabled = gist?.history_enabled !== false
  const requestedTab = tabName(search.get('tab'))
  const tab = (requestedTab === 'discussion' && session?.comments_enabled === false) || (requestedTab === 'history' && !historyEnabled) ? 'files' : requestedTab
  const requestedRevision = search.get('revision') || undefined
  const hiddenRevision = !historyEnabled && (requestedTab === 'history' || (requestedRevision && !gist?.revision?.startsWith(requestedRevision.toLowerCase())))
  const revision = historyEnabled && requestedTab === 'files' ? requestedRevision : undefined
  const targetFile = tab === 'files' && !hiddenRevision ? search.get('file') : null
  const line = Number(search.get('line'))
  const targetLine = Number.isSafeInteger(line) && line > 0 ? line : null
  const diffRevision = tab === 'history' && search.get('view') === 'diff' ? requestedRevision : undefined
  const previousDiff = useRef(diffRevision)
  const historical = revision && revision !== gist?.revision
  const older = useResource<Gist>(gist && historical ? `${path}/revisions/${encodeURIComponent(revision)}` : null)
  const view = historical ? older : current
  const owned = Boolean(gist && session?.user?.username === gist.owner)
  const containsBinary = Boolean(gist?.binary_files?.length)
  const canEditTasks = gist && owned && session?.gist_write === true && tab === 'files' && !requestedRevision
    && !gist.archived && !containsBinary && gist.revision && gist.version
  const canPublish = Boolean(owned && !containsBinary && session?.github_device_enabled && gist && gist.visibility !== 'private'
    && Object.keys(gist.files).every(filename => !filename.includes('/')))
  const github = useResource<GitHubStatus>(canPublish ? '/github' : null)
  const canPublishGitLab = Boolean(owned && session?.gist_write && session.enabled_plugins?.includes('gitlab-snippets')
    && gist?.revision && !containsBinary && !requestedRevision && !gist.archived && gist.visibility !== 'private' && gist.file_count >= 1 && gist.file_count <= 10)
  const gitlab = useResource<GitLabStatus>(canPublishGitLab ? '/gitlab' : null)
  const gitlabConnected = canPublishGitLab && gitlab.data?.enabled && gitlab.data.connected
  const gitlabLink = useResource<GitLabLink>(gitlabConnected ? `${path}/gitlab` : null)

  useEffect(() => {
    if (previousDiff.current === diffRevision) return
    previousDiff.current = diffRevision
    // Move focus only when navigation removed the control that held it.
    if (document.activeElement === document.body) {
      (diffHeading.current ?? activeTab.current)?.focus()
    }
  }, [diffRevision])

  function openTab(nextTab: DetailTab) {
    setNotice(undefined)
    setSearch(detailSearch(search, nextTab))
  }

  async function action(work: () => Promise<void>) {
    if (actionInFlight.current) return
    actionInFlight.current = true
    setSaving(true)
    setError(undefined)
    setNotice(undefined)
    try { await work() } catch (failure) { setError(failure) } finally {
      actionInFlight.current = false
      setSaving(false)
    }
  }

  const shareSearch = diffRevision ? `?${detailSearch(new URLSearchParams(), 'history', diffRevision)}` : ''
  const link = `${location.origin}${path}${shareSearch}`
  const signup = `/signin?next=${encodeURIComponent(location.pathname + location.search + location.hash)}`
  if (!gist) return <div className="detail-screen">
    <ButtonLink variant="ghost" className="button subtle mobile-return" to={back}><ArrowLeft size={17} aria-hidden="true" />{t('back')}</ButtonLink>
    {current.error != null ? <ErrorNote error={current.error} retry={current.refresh} /> : <Loading />}
  </div>
  const canManage = owned || session?.user?.admin
  const canShare = owned && !requestedRevision && gist.visibility === 'private' && Boolean(gist.revision) && !gist.archived
    && (!gist.expires_at || Date.parse(gist.expires_at) > Date.now())
  const ownerName = preferredName(gist.owner, gist.owner_display_name)
  const object = view.data
  const tabs = ([{ name: 'files', icon: FileCode2 }, { name: 'history', icon: History }, { name: 'discussion', icon: MessageSquare }] as const).filter(entry => (
    (entry.name !== 'history' || historyEnabled) && (entry.name !== 'discussion' || session?.comments_enabled !== false)
  ))

  function toggleHistory() {
    const run = async () => {
      const { enabled } = await api<{ enabled: boolean }>(`${path}/history`, { method: 'PUT', body: { enabled: !historyEnabled } })
      current.setData({ ...gist!, history_enabled: enabled })
      reloadList()
      if (!enabled && (requestedTab === 'history' || requestedRevision)) openTab('files')
      setNotice(enabled ? 'historyEnabled' : 'historyDisabled')
    }
    if (historyEnabled) setConfirm({ title: t('disableHistoryQuestion'), body: t('disableHistoryHelp'), label: t('disableHistory'), action: run })
    else void action(run)
  }

  function saveTask(filename: string, source: string, change: TaskChange) {
    if (!gist || !canEditTasks || taskEdit || gist.files[filename] !== source) return
    const content = applyTaskChange(source, change)
    if (content === undefined) return
    const body: GistInput = {
      title: gist.title, description: gist.description, visibility: gist.visibility, topics: gist.topics,
      files: { ...gist.files, [filename]: content }, revision: gist.revision, version: gist.version, expires_at: gist.expires_at,
    }
    void action(async () => {
      setTaskEdit({ filename, content })
      try {
        current.setData(await api<Gist>(path, { method: 'PATCH', body }))
        reloadList()
      } finally {
        setTaskEdit(undefined)
      }
    })
  }

  function scheduleArchive() {
    const run = async () => {
      const result = await api<Gist>(path, { method: 'PATCH', body: { ...gist, archived: !gist!.archived } })
      current.setData(result)
      reloadList()
      setNotice('saved')
    }
    if (gist!.archived) void action(run)
    else setConfirm({ title: t('archiveQuestion'), body: t('archiveHelp'), label: t('archive'), action: run })
  }

  function pushGitHub() {
    setConfirm({ title: t('pushQuestion'), label: t('push'), body: t(gist!.visibility === 'public' ? 'pushHelp' : 'pushUnlistedHelp'), action: async () => {
      current.setData(await api<Gist>(`${path}/github/push`, { method: 'POST' }))
      reloadList()
      setNotice('pushed')
    } })
  }

  function showGitLabLink(url: string, message: Message) {
    gitlabLink.setData({ url, recovery_required: false })
    setNotice(message)
  }

  function pushGitLab() {
    setConfirm({ title: t('gitlabPushQuestion'), label: t('gitlabPush'), body: t(gist!.visibility === 'public' ? 'gitlabPushPublicHelp' : 'gitlabPushUnlistedHelp'), action: async () => {
      try {
        const result = await api<{ url: string }>(`${path}/gitlab/push`, { method: 'POST' })
        showGitLabLink(result.url, 'gitlabPushed')
      } catch (failure) {
        gitlabLink.refresh()
        throw failure
      }
    } })
  }

  return <article className="detail-screen">
    <ButtonLink variant="ghost" className="button subtle mobile-return" to={back}><ArrowLeft size={17} aria-hidden="true" />{t('back')}</ButtonLink>
    <header className="detail-head">
      <div className="detail-main">
        <div className="detail-owner"><Avatar username={gist.owner} small /> {gist.owner_profile_visible === false ? <span>{ownerName}</span> : <Link to={userPath(gist.owner)}>{ownerName}</Link>}</div>
        <h1>{gist.title}</h1>
        {gist.description && <p className="detail-description">{gist.description}</p>}
      </div>
      <div className="detail-actions">
        {canManage && !gist.archived && !containsBinary && <ButtonLink className="button" to={`/gists/${encodeURIComponent(id)}/edit`}><Pencil size={16} aria-hidden="true" />{t('edit')}</ButtonLink>}
        {session?.user ? <Button className="button" type="button" aria-pressed={gist.starred} disabled={saving} onClick={() => void action(async () => {
          const { starred } = await api<{ starred: boolean }>(`${path}/star`, { method: 'PUT' })
          current.setData({ ...gist, starred, stars: Math.max(0, gist.stars + (starred ? 1 : -1)) })
          reloadList()
        })}><Star aria-hidden="true" size={16} className={gist.starred ? 'starred' : undefined} />{t(gist.starred ? 'unstar' : 'star')}<span className="action-count">{gist.stars}</span></Button>
          : <ButtonLink className="button" to={signup}><Star size={16} aria-hidden="true" />{t('star')}<span className="action-count">{gist.stars}</span></ButtonLink>}
        <DropdownMenu>
          <DropdownMenu.Trigger render={<Button ref={more} shape="square" className="icon-button" aria-label={t('more')} />}><MoreHorizontal size={21} aria-hidden="true" /></DropdownMenu.Trigger>
          <DropdownMenu.Content align="end" className="nibble-dropdown">
            <DropdownMenu.Item onClick={() => void action(async () => { await copyText(link); setNotice('copied') })} icon={<Link2 size={16} aria-hidden="true" />}>{t('share')}</DropdownMenu.Item>
            {canShare && <DropdownMenu.Item onClick={() => setShareOpen(true)} icon={<Link2 size={16} aria-hidden="true" />}>{t('shareCreate')}</DropdownMenu.Item>}
            {gist.named_path && <DropdownMenu.Item onClick={() => void action(async () => { await copyText(`${location.origin}${gist.named_path}${shareSearch}`); setNotice('copied') })} icon={<Link2 size={16} aria-hidden="true" />}>{t('copyNamedLink')}</DropdownMenu.Item>}
            {gist.clone_url && <DropdownMenu.Item onClick={() => void action(async () => { await copyText(gist.clone_url!); setNotice('copied') })} icon={<Clipboard size={16} aria-hidden="true" />}>{t('clone')}</DropdownMenu.Item>}
            {gist.ssh_url && <DropdownMenu.Item onClick={() => void action(async () => { await copyText(gist.ssh_url!); setNotice('copied') })} icon={<Clipboard size={16} aria-hidden="true" />}>{t('cloneSsh')}</DropdownMenu.Item>}
            {gist.visibility !== 'private' && <DropdownMenu.Item onClick={() => setEmbed(true)} icon={<Code2 size={16} aria-hidden="true" />}>{t('embedSnippet')}</DropdownMenu.Item>}
            <DropdownMenu.Item onClick={() => void action(() => downloadFile(archiveUrl(id, diffRevision ?? revision), `${gist.title.replace(/[^\p{L}\p{N}._-]/gu, '-') || id}.zip`))} icon={<Download size={16} aria-hidden="true" />}>{t('download')}</DropdownMenu.Item>
            <DropdownMenu.LinkItem render={<Link to={`${path}/stars`} />} icon={<Star size={16} aria-hidden="true" />}>{t('stargazers')} ({gist.stars})</DropdownMenu.LinkItem>
            {gist.forks > 0 && <DropdownMenu.LinkItem render={<Link to={`${path}/forks`} />} icon={<GitFork size={16} aria-hidden="true" />}>{t('viewForks')} ({gist.forks})</DropdownMenu.LinkItem>}
            {session?.user && <DropdownMenu.Item disabled={saving} onClick={() => void action(async () => {
              const fork = await api<Gist>(`${path}/forks`, { method: 'POST' })
              navigate(`/gists/${encodeURIComponent(fork.id)}?scope=forked`)
            })} icon={<GitFork size={16} aria-hidden="true" />}>{t('createFork')}</DropdownMenu.Item>}
            {canPublish && (github.data?.connected
              ? <DropdownMenu.Item onClick={pushGitHub} icon={<ArrowUpRight size={16} aria-hidden="true" />}>{t('push')}</DropdownMenu.Item>
              : !github.loading && <DropdownMenu.LinkItem render={<Link to="/settings/plugins?tab=github-gist" />} icon={<ArrowUpRight size={16} aria-hidden="true" />}>{t('connect')}</DropdownMenu.LinkItem>)}
            {canPublishGitLab && (gitlabConnected
              ? gitlabLink.data?.recovery_required
                ? <DropdownMenu.Item onClick={() => setGitlabRecovery(true)} icon={<Link2 size={16} aria-hidden="true" />}>{t('gitlabRecover')}</DropdownMenu.Item>
                : !gitlabLink.loading && <DropdownMenu.Item onClick={pushGitLab} icon={<ArrowUpRight size={16} aria-hidden="true" />}>{t('gitlabPush')}</DropdownMenu.Item>
              : !gitlab.loading && gitlab.data?.enabled !== false && <DropdownMenu.LinkItem render={<Link to="/settings/plugins?tab=gitlab-snippets" />} icon={<ArrowUpRight size={16} aria-hidden="true" />}>{t('gitlabConnect')}</DropdownMenu.LinkItem>)}
            {owned && session?.gist_write && <DropdownMenu.Item disabled={saving} onClick={toggleHistory} icon={<History size={16} aria-hidden="true" />}>{t(historyEnabled ? 'disableHistory' : 'enableHistory')}</DropdownMenu.Item>}
            {canManage && !containsBinary && <DropdownMenu.Item onClick={scheduleArchive} icon={<Archive size={16} aria-hidden="true" />}>{t(gist.archived ? 'unarchive' : 'archive')}</DropdownMenu.Item>}
            {canManage && <DropdownMenu.Item variant="danger" onClick={() => setConfirm({ title: t('deleteQuestion'), body: t('deleteHelp'), label: t('delete'), destroy: true, action: async () => {
              await api<void>(path, { method: 'DELETE' })
              reloadList()
              navigate(back, { replace: true })
            } })} icon={<Trash2 size={16} aria-hidden="true" />}>{t('delete')}</DropdownMenu.Item>}
          </DropdownMenu.Content>
        </DropdownMenu>
      </div>
    </header>
    <div className="detail-meta">
      <VisibilityLabel visibility={gist.visibility} archived={gist.archived} />
      {gist.github_id && <a className="inline-action" href={`https://gist.github.com/${encodeURIComponent(gist.github_id)}`} target="_blank" rel="noreferrer">{t('github')}<ArrowUpRight size={14} aria-hidden="true" /></a>}
      {gitlabLink.data?.url && <a className="inline-action" href={gitlabLink.data.url} target="_blank" rel="noreferrer">{t('gitlab')}<ArrowUpRight size={14} aria-hidden="true" /></a>}
      <time dateTime={gist.updated_at} title={time(gist.updated_at)}>{t('updated')} {time(gist.updated_at)}</time>
      {gist.expires_at && <time dateTime={gist.expires_at}>{t('expires')} {time(gist.expires_at)}</time>}
      {gist.fork_of && <Link className="inline-action" to={`/gists/${encodeURIComponent(gist.fork_of)}`}><GitFork size={14} aria-hidden="true" />{t('sourceSnippet')}</Link>}
    </div>
    {gist.topics.length > 0 && <ul className="topic-links" aria-label={t('topics')}>
      {gist.topics.map(topic => <li key={topic}><Link to={`/library/${gist.visibility === 'public' ? 'public' : 'mine'}?topic=${encodeURIComponent(topic)}`}>{topic}</Link></li>)}
    </ul>}
    <nav className="detail-tabs" aria-label={gist.title}>
      {tabs.map(({ name, icon: Icon }) => <button type="button" key={name} ref={tab === name ? activeTab : undefined} aria-current={tab === name ? 'page' : undefined} className={tab === name ? 'active' : ''} onClick={() => openTab(name)}><Icon size={17} aria-hidden="true" /><span>{t(name)}</span>{name === 'files' && <span className="tab-count">{gist.file_count}</span>}</button>)}
    </nav>
    <div className="tab-content">
      {notice && <Notice close={() => setNotice(undefined)}>{t(notice)}</Notice>}
      {hiddenRevision && !notice && <Notice>{t('historyIsOff')} <button className="text-button" type="button" onClick={() => openTab('files')}>{t('currentRevision')}</button></Notice>}
      {gitlabLink.data?.recovery_required && <p className="error-note" role="status">{t('gitlabRecoverPending')}</p>}
      {error != null && <ErrorNote error={error} />}
      {tab === 'history' ? (diffRevision
        ? <RevisionDiffPanel path={`${path}/revisions/${encodeURIComponent(diffRevision)}/diff`} revision={diffRevision} search={search} heading={diffHeading} />
        : <HistoryList id={id} search={search} />)
        : tab === 'discussion' ? <Discussion id={id} session={session} archived={gist.archived} />
          : <>
            {revision && <Notice>{t('viewedRevision')} <code>{revision.slice(0, 12)}</code> <button className="text-button" type="button" onClick={() => openTab('files')}>{t('currentRevision')}</button></Notice>}
            {view.error != null && <ErrorNote error={view.error} retry={view.refresh} />}
            {view.loading && !object && <Loading />}
            {object && Object.entries(object.files).map(([filename, content]) => <FilePanel key={`${revision || 'latest'}:${filename}:${targetFile === filename ? locationKey : ''}`}
              id={id} filename={filename} revision={revision}
              target={targetFile === filename ? targetLine : undefined}
              content={!revision && taskEdit?.filename === filename ? taskEdit.content : content}
              tasks={canEditTasks && filePreviewKind(filename) === 'markdown'
                ? { pending: saving, change: change => saveTask(filename, content, change) } : undefined} />)}
            {object?.binary_files?.map(filename => <BinaryPanel key={`${revision || 'latest'}:${filename}:${targetFile === filename ? locationKey : ''}`} id={id} filename={filename} revision={revision} targeted={targetFile === filename} />)}
          </>}
    </div>
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} restoreFocus={() => more.current?.focus()} />
    {canShare && <CreateShareDialog path={path} open={shareOpen} dismiss={() => setShareOpen(false)} restoreFocus={() => more.current?.focus()} />}
    <GitLabLinkDialog path={path} open={Boolean(gitlabConnected && gitlabRecovery)} dismiss={() => setGitlabRecovery(false)} linked={url => showGitLabLink(url, 'gitlabRecovered')} restoreFocus={() => more.current?.focus()} />
    {gist.visibility !== 'private' && <EmbedDialog gist={gist} open={embed} dismiss={() => setEmbed(false)} copied={() => setNotice('copied')} restoreFocus={() => more.current?.focus()} />}
  </article>
}

function HistoryList({ id, search }: { id: string; search: URLSearchParams }) {
  const { t, time } = usePreferences()
  const { data, error, loading, refresh } = useResource<Revision[]>(`${gistApi(id)}/commits`)
  if (error != null) return <ErrorNote error={error} retry={refresh} />
  if (loading || !data) return <Loading />
  return data.length ? <ol className="revision-list" role="list">
    {data.map(revision => {
      const shortSha = revision.sha.slice(0, 8)
      return <li key={revision.sha}>
        <div className="revision-summary">
          <GitCommitHorizontal size={21} aria-hidden="true" />
          <div>
            <div>{revision.message}</div>
            <small><code>{shortSha}</code> · {revision.author} · <time dateTime={revision.date}>{time(revision.date)}</time></small>
          </div>
        </div>
        <div className="cluster">
          <ButtonLink size="sm" className="button small" to={{ search: detailSearch(search, 'history', revision.sha).toString() }} aria-label={`${t('viewDiff')} ${shortSha}`}>{t('viewDiff')}</ButtonLink>
          <ButtonLink size="sm" className="button small" to={{ search: detailSearch(search, 'files', revision.sha).toString() }} aria-label={`${t('viewSnapshot')} ${shortSha}`}>{t('viewSnapshot')}</ButtonLink>
        </div>
      </li>
    })}
  </ol> : <p className="quiet">{t('noRevisions')}</p>
}

function RevisionDiffPanel({ path, revision, search, heading }: {
  path: string; revision: string; search: URLSearchParams; heading: RefObject<HTMLHeadingElement | null>
}) {
  const { t } = usePreferences()
  const { data, error, loading, refresh } = useResource<RevisionDiff>(path)
  const sha = data?.sha ?? revision
  return <section className="revision-diff">
    <header className="revision-diff-head">
      <h2 ref={heading} tabIndex={-1}>{t('revisionDiff')} <code>{sha.slice(0, 8)}</code></h2>
      <div className="cluster">
        <ButtonLink size="sm" className="button small" to={{ search: detailSearch(search, 'history').toString() }}><ArrowLeft size={15} aria-hidden="true" />{t('backToRevisions')}</ButtonLink>
        <ButtonLink size="sm" className="button small" to={{ search: detailSearch(search, 'files', sha).toString() }}>{t('viewSnapshot')}</ButtonLink>
      </div>
    </header>
    {error != null && <ErrorNote error={error} retry={refresh} />}
    {loading && <Loading />}
    {data?.truncated && <p className="quiet" role="status">{t('truncatedDiff')}</p>}
    {data && !data.patch && !data.truncated && <p className="quiet" role="status">{t('emptyDiff')}</p>}
    {data?.patch && <div className="file-panel">
      <div className="revision-patch" role="region" aria-label={t('revisionDiff')} tabIndex={0}>
        <CodeBlock code={data.patch} language="diff" />
      </div>
    </div>}
  </section>
}

function Discussion({ id, session, archived }: { id: string; session: Session | undefined; archived: boolean }) {
  const { t, time } = usePreferences()
  const location = useLocation()
  const path = `${gistApi(id)}/comments`
  const entries = useResource<Comment[]>(path)
  const [body, setBody] = useState('')
  const [editing, setEditing] = useState<Comment['id'] | null>(null)
  const [editingBody, setEditingBody] = useState('')
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const [pending, setPending] = useState(false)
  const [error, setError] = useState<unknown>()
  const commentHash = location.hash.startsWith('#comment-') ? location.hash : null
  const linkedComment = commentHash ? entries.data?.find(comment => `#comment-${encodeURIComponent(comment.id)}` === commentHash) : undefined
  const linkedId = linkedComment ? `comment-${linkedComment.id}` : undefined

  useEffect(() => {
    if (!linkedId) return
    // The link may be opened before the asynchronous comments list is mounted.
    const frame = requestAnimationFrame(() => {
      const target = document.getElementById(linkedId)
      target?.scrollIntoView({ block: 'start' })
      target?.focus({ preventScroll: true })
    })
    return () => cancelAnimationFrame(frame)
  }, [linkedId, location.key])

  async function save(event: FormEvent, commentId?: Comment['id']) {
    event.preventDefault()
    if (pending) return
    const edit = commentId !== undefined
    const text = (edit ? editingBody : body).trim()
    if (!text) return
    setPending(true)
    setError(undefined)
    try {
      if (edit) {
        await api<Comment>(`${path}/${encodeURIComponent(commentId)}`, { method: 'PATCH', body: { body: text } })
        setEditing(null)
      } else {
        await api<Comment>(path, { method: 'POST', body: { body: text } })
        setBody('')
      }
      entries.refresh()
    } catch (failure) { setError(failure) } finally { setPending(false) }
  }

  return <section className="discussion" aria-label={t('discussion')}>
    {entries.error != null && <ErrorNote error={entries.error} retry={entries.refresh} />}
    {entries.loading && !entries.data && <Loading />}
    {commentHash && !linkedComment && entries.data && !entries.loading && entries.error == null
      ? <p className="quiet" role="status">{t('commentUnavailable')}</p>
      : entries.data?.length === 0 && <p className="quiet">{t('noComments')}</p>}
    {error != null && <ErrorNote error={error} />}
    {entries.data?.map(comment => <article className="comment" key={comment.id} id={`comment-${comment.id}`} tabIndex={-1} data-linked={comment.id === linkedComment?.id || undefined}>
      <div className="comment-header">
        <Avatar username={comment.author} small /><strong>{preferredName(comment.author, comment.author_display_name)}</strong>
        <Link className="comment-link" to={{ search: location.search, hash: `#comment-${encodeURIComponent(comment.id)}` }}
          aria-current={comment.id === linkedComment?.id ? 'location' : undefined}>
          <span className="sr-only">{t('commentLink')} · {preferredName(comment.author, comment.author_display_name)} · </span>
          <time dateTime={comment.created_at}>{time(comment.created_at)}</time><Link2 size={14} aria-hidden="true" />
        </Link>
      </div>
      {editing === comment.id ? <form onSubmit={event => void save(event, comment.id)}>
        <label className="field"><span className="sr-only">{t('editComment')}</span><textarea value={editingBody} onChange={event => setEditingBody(event.target.value)} rows={3} required /> </label>
        <div className="form-actions"><Button className="button" type="button" onClick={() => setEditing(null)}>{t('cancel')}</Button><Button variant="primary" type="submit" className="button primary" disabled={pending}>{t('save')}</Button></div>
      </form> : <p className="comment-body">{comment.body}</p>}
      {(session?.user?.username === comment.author || session?.user?.admin) && editing !== comment.id && <div className="comment-actions">
        {!archived && <Button variant="ghost" size="sm" type="button" className="button subtle small" onClick={() => { setEditing(comment.id); setEditingBody(comment.body) }}><Pencil size={15} aria-hidden="true" />{t('edit')}</Button>}
        <Button variant="secondary-destructive" size="sm" type="button" className="button subtle small danger-text" onClick={() => setConfirm({ title: t('deleteComment'), body: t('deletedComment'), label: t('delete'), destroy: true, action: async () => {
          await api<void>(`${path}/${encodeURIComponent(comment.id)}`, { method: 'DELETE' })
          entries.refresh()
        } })}><Trash2 size={15} aria-hidden="true" />{t('delete')}</Button>
      </div>}
    </article>)}
    {!archived && entries.error == null && <>
      {session?.user ? <form className="comment-form" onSubmit={event => void save(event)}>
        <label className="field"><span>{t('writeComment')}</span><textarea value={body} onChange={event => setBody(event.target.value)} rows={4} required /></label>
        <div className="form-actions"><Button variant="primary" type="submit" className="button primary" disabled={pending || !body.trim()}>{t('postComment')}</Button></div>
      </form> : <ButtonLink className="button" to={`/signin?next=${encodeURIComponent(location.pathname + location.search + location.hash)}`}>{t('signIn')}</ButtonLink>}
    </>}
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} />
  </section>
}
