import { ButtonGroup } from '@cloudflare/kumo/components/button-group'
import { DropdownMenu } from '@cloudflare/kumo/components/dropdown'
import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { ArrowLeft, Braces, Check, ChevronDown, EyeOff, FileUp, Globe2, Lock, Plus, Trash2 } from 'lucide-react'
import { lazy, Suspense, useId, useRef, useState } from 'react'
import type { ChangeEvent, DragEvent, FormEvent } from 'react'
import { useNavigate, useParams } from 'react-router-dom'
import { api, gistApi } from './api'
import type { Gist, GistInput, Visibility } from './api'
import { FilePreview, filePreviewKind } from './files'
import { usePreferences } from './preferences'
import type { Message } from './preferences'
import { TopicField } from './topic-field'
import { ButtonLink, ErrorNote, Loading, useResource } from './ui'

type FileEdit = { name: string; content: string }
type DraftFile = FileEdit & { id: string; pristineStarter?: boolean }
const fileSizeLimit = 2 * 1024 * 1024
const maxFiles = 100
const visibilityOptions = { private: Lock, unlisted: EyeOff, public: Globe2 }
const createLabels = { private: 'createPrivate', unlisted: 'createUnlisted', public: 'createPublic' } as const
const expirationOptions = [
  ['1', 'expireHour'], ['12', 'expireHours'], ['24', 'expireDay'], ['168', 'expireWeek'], ['360', 'expireFifteenDays'],
] as const
const CodeEditor = lazy(() => import('./code-editor'))

function emptyFile(): DraftFile {
  return { id: globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random()}`, name: '', content: '' }
}

export function Editor({ username, allowUpload = true }: { username?: string; allowUpload?: boolean }) {
  const { id } = useParams()
  const detail = useResource<Gist>(id ? gistApi(id) : null)
  if (detail.error != null) return <div className="page-width"><ErrorNote error={detail.error} retry={detail.refresh} /></div>
  if (id && !detail.data) return <div className="page-width"><Loading /></div>
  if (detail.data?.binary_files?.length) return <BinaryRestriction id={detail.data.id} />
  return <EditForm key={id ?? 'new'} original={detail.data} allowUpload={allowUpload} username={username} />
}

function BinaryRestriction({ id }: { id: string }) {
  const { t } = usePreferences()
  return <section className="page-width edit-screen">
    <ButtonLink variant="ghost" className="button subtle back" to={`/gists/${encodeURIComponent(id)}`}><ArrowLeft size={17} aria-hidden="true" />{t('back')}</ButtonLink>
    <h1>{t('editSnippet')}</h1>
    <p>{t('binaryEditing')}</p>
  </section>
}

function EditForm({ original, allowUpload, username }: { original?: Gist; allowUpload: boolean; username?: string }) {
  const { t } = usePreferences()
  const go = useNavigate()
  const [title, setTitle] = useState(original?.title ?? '')
  const [slug, setSlug] = useState('')
  const [expiryMode, setExpiryMode] = useState(original?.expires_at ? 'custom' : '')
  const [description, setDescription] = useState(original?.description ?? '')
  const [visibility, setVisibility] = useState<Visibility>(original?.visibility ?? 'private')
  const [topics, setTopics] = useState(original?.topics ?? [])
  const [message, setMessage] = useState('')
  const [expires, setExpires] = useState(() => {
    if (!original?.expires_at) return ''
    const date = new Date(original.expires_at)
    return Number.isFinite(date.valueOf()) ? new Date(date.valueOf() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16) : ''
  })
  const [files, setFiles] = useState<DraftFile[]>(() => original
    ? Object.entries(original.files).map(([name, content]) => ({ ...emptyFile(), name, content }))
    : [{ ...emptyFile(), pristineStarter: true }])
  const [localError, setLocalError] = useState<Message>()
  const [remoteError, setRemoteError] = useState<unknown>()
  const [pending, setPending] = useState(false)
  const [uploading, setUploading] = useState(false)
  const [dragging, setDragging] = useState(false)
  const fileInput = useRef<HTMLInputElement>(null)
  const topicInput = useRef<HTMLInputElement>(null)
  const back = original ? `/gists/${encodeURIComponent(original.id)}` : '/'

  function setFile(id: string, patch: Partial<FileEdit>) {
    setFiles(previous => previous.map(file => {
      if (file.id !== id) return file
      const next = { ...file, ...patch }
      if (next.name === file.name && next.content === file.content) return file
      return { ...next, pristineStarter: false }
    }))
  }

  async function upload(list: FileList | null) {
    if (!allowUpload || uploading || !list?.length) return
    setLocalError(undefined)
    const existing = files.filter(file => !file.pristineStarter)
    if (list.length + existing.length > maxFiles) { setLocalError('tooManyFiles'); return }
    const bytes = existing.reduce((sum, file) => sum + new TextEncoder().encode(file.content).length, 0)
    if (Array.from(list).reduce((sum, file) => sum + file.size, bytes) > fileSizeLimit) { setLocalError('fileTooLarge'); return }
    setUploading(true)
    try {
      const entries = await Promise.all(Array.from(list, async file => {
        if (file.size > fileSizeLimit) throw new RangeError('File too large')
        const content = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(await file.arrayBuffer())
        if (content.includes('\0')) throw new TypeError('File contains binary data')
        return { ...emptyFile(), name: file.name, content }
      }))
      setFiles(previous => previous[0]?.pristineStarter
        ? [...entries, ...previous.slice(1)]
        : [...previous, ...entries])
    } catch (failure) { setLocalError(failure instanceof RangeError ? 'fileTooLarge' : 'fileCannotRead') } finally { setUploading(false) }
  }

  async function save(event: FormEvent) {
    event.preventDefault()
    if (pending || uploading) return
    setLocalError(undefined)
    setRemoteError(undefined)
    const names = files.map(file => file.name.trim())
    if (names.includes('')) { setLocalError('noNamedFile'); return }
    if (new Set(names).size !== names.length) { setLocalError('duplicateFile'); return }
    const expiry = expiryMode === 'custom' ? new Date(expires) : expiryMode ? new Date(Date.now() + Number(expiryMode) * 3_600_000) : undefined
    if (expiry && (!Number.isFinite(expiry.valueOf()) || expiry.valueOf() <= Date.now())) { setLocalError('futureExpiry'); return }
    const draftTopic = topicInput.current?.value.trim().toLowerCase()
    const body: GistInput = {
      title: title.trim(), description, visibility,
      topics: draftTopic && !topics.includes(draftTopic) ? [...topics, draftTopic] : topics,
      files: Object.fromEntries(files.map((file, index) => [names[index], file.content])),
      revision: original?.revision, version: original?.version, message: message.trim() || undefined,
      expires_at: expiry?.toISOString(), slug: original ? undefined : slug.trim() || undefined,
    }
    setPending(true)
    try {
      const result = await api<Gist>(original ? gistApi(original.id) : '/gists', { method: original ? 'PATCH' : 'POST', body })
      go(`/gists/${encodeURIComponent(result.id)}?scope=mine`, { replace: true })
    } catch (failure) { setRemoteError(failure) } finally { setPending(false) }
  }

  function drop(event: DragEvent) {
    event.preventDefault()
    setDragging(false)
    void upload(event.dataTransfer.files)
  }

  function onFiles(event: ChangeEvent<HTMLInputElement>) {
    void upload(event.currentTarget.files)
    event.currentTarget.value = ''
  }

  return <section className="edit-screen compose-screen" aria-labelledby="edit-title">
    <ButtonLink variant="ghost" className="button subtle back" to={back}><ArrowLeft size={17} aria-hidden="true" />{t('back')}</ButtonLink>
    <h1 id="edit-title">{t(original ? 'editSnippet' : 'new')}</h1>
    <form className="compose-form" onSubmit={event => void save(event)}>
      <div className="file-editor-list" onDragOver={event => {
        if (allowUpload && event.dataTransfer.types.includes('Files')) { event.preventDefault(); setDragging(true) }
      }} onDragLeave={event => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setDragging(false)
      }} onDrop={drop}>
        {files.map(file => <FileEditor key={file.id} file={file} update={patch => setFile(file.id, patch)} remove={files.length > 1 ? () => setFiles(previous => previous.filter(item => item.id !== file.id)) : undefined} />)}
        <Button className="button compose-add" type="button" disabled={uploading || files.length >= maxFiles} onClick={() => setFiles(previous => [...previous, emptyFile()])}><Plus size={17} aria-hidden="true" />{t('addFile')}</Button>
        {allowUpload && <>
          <input ref={fileInput} type="file" multiple hidden onChange={onFiles} />
          <Button className={`button compose-upload${dragging ? ' is-dragging' : ''}`} type="button" variant="ghost" disabled={uploading} onClick={() => fileInput.current?.click()}>
            <FileUp size={26} aria-hidden="true" /><span>{t(uploading ? 'loading' : 'fileDrop')}</span><small>{t('uploadLimit')}</small>
          </Button>
        </>}
        {localError && <p className="error-note" role="alert">{t(localError)}</p>}
        {remoteError != null && <ErrorNote error={remoteError} />}
      </div>
      <div className="compose-side">
        <div className="editor-fields">
          <label className="field"><span>{t('title')}</span><Input value={title} onChange={event => setTitle(event.target.value)} placeholder={t('titlePlaceholder')} maxLength={original ? 240 : 160} autoComplete="off" /></label>
          {!original && username && <label className="field"><span>{t('customPath')}</span><span className="compose-path"><span>{username}/</span><Input value={slug} onChange={event => setSlug(event.target.value)} placeholder={t('customPathPlaceholder')} maxLength={32} pattern="[a-zA-Z0-9\-]+" autoComplete="off" spellCheck={false} /></span></label>}
          <label className="field"><span>{t('description')}</span><textarea value={description} onChange={event => setDescription(event.target.value)} placeholder={t('descriptionPlaceholder')} maxLength={1000} rows={3} /></label>
          <TopicField input={topicInput} topics={topics} setTopics={setTopics} />
          {original ? <>
            <label className="field"><span>{t('visibility')}</span><select value={visibility} onChange={event => setVisibility(event.target.value as Visibility)}>
              {(Object.keys(visibilityOptions) as Visibility[]).map(option => <option key={option} value={option}>{t(option)}</option>)}
            </select></label>
            <label className="field"><span>{t('expires')}</span><Input type="datetime-local" value={expires} onChange={event => { setExpires(event.target.value); setExpiryMode(event.target.value ? 'custom' : '') }} required={Boolean(original.expires_at)} /></label>
            <label className="field"><span>{t('commitMessage')}</span><Input value={message} onChange={event => setMessage(event.target.value)} maxLength={400} /></label>
          </> : <>
            <label className="field"><span>{t('expires')}</span><select value={expiryMode} onChange={event => setExpiryMode(event.target.value)}>
              <option value="">{t('expireNever')}</option>
              {expirationOptions.map(([hours, label]) => <option key={hours} value={hours}>{t(label)}</option>)}
              <option value="custom">{t('expireCustom')}</option>
            </select></label>
            {expiryMode === 'custom' && <label className="field"><span>{t('expireCustom')}</span><Input type="datetime-local" value={expires} onChange={event => setExpires(event.target.value)} required /></label>}
          </>}
        </div>
        {original ? <Button className="button" variant="primary" type="submit" disabled={pending || uploading}>{t('save')}</Button> :
          <ButtonGroup className="compose-submit" aria-label={t('create')}>
            <Button variant="primary" type="submit" disabled={pending || uploading}>{t(pending ? 'creating' : createLabels[visibility])}</Button>
            <DropdownMenu>
              <DropdownMenu.Trigger render={<Button variant="primary" type="button" shape="square" disabled={pending} aria-label={t('visibility')} />}><ChevronDown size={16} aria-hidden="true" /></DropdownMenu.Trigger>
              <DropdownMenu.Content className="nibble-dropdown" align="end">
                {(Object.entries(visibilityOptions) as [Visibility, typeof Lock][]).reverse().map(([option, Icon]) => <DropdownMenu.Item key={option} onClick={() => setVisibility(option)} icon={<Icon size={16} aria-hidden="true" />}>
                  {t(option)}{option === visibility && <Check size={14} aria-label={t('selected')} />}
                </DropdownMenu.Item>)}
              </DropdownMenu.Content>
            </DropdownMenu>
          </ButtonGroup>}
      </div>
    </form>
  </section>
}

function FileEditor({ file, update, remove }: { file: DraftFile; update: (patch: Partial<FileEdit>) => void; remove?: () => void }) {
  const { prefs, t } = usePreferences()
  const [preview, setPreview] = useState(false)
  const [tabs, setTabs] = useState(prefs.indent === 'tab')
  const [tabSize, setTabSize] = useState(prefs.indent === '2' ? 2 : 4)
  const [wrap, setWrap] = useState(false)
  const helpId = useId()
  const canPreview = Boolean(filePreviewKind(file.name))
  const showPreview = canPreview && preview
  const label = file.name.trim() ? `${t('fileContent')} (${file.name.trim()})` : t('fileContent')

  return <section className="file-panel editor-panel" aria-label={file.name || t('files')}>
    <div className="file-bar compose-file-bar"><label className="file-name-field"><span className="sr-only">{t('filename')}</span><Input value={file.name} onChange={event => update({ name: event.target.value })} placeholder={t('filenamePlaceholder')} required autoComplete="off" spellCheck={false} /></label>
      <div className="file-actions compose-file-controls">
        <select aria-label={t('indent')} value={tabs ? 'tabs' : 'spaces'} onChange={event => setTabs(event.target.value === 'tabs')}>
          <option value="spaces">{t('indentSpaces')}</option><option value="tabs">{t('useTabs')}</option>
        </select>
        <select aria-label={t('indentWidth')} value={tabSize} onChange={event => setTabSize(Number(event.target.value))}>
          {[2, 4, 8].map(width => <option key={width} value={width}>{width}</option>)}
        </select>
        <select aria-label={t('lineWrapping')} value={wrap ? 'on' : 'off'} onChange={event => setWrap(event.target.value === 'on')}>
          <option value="off">{t('noWrap')}</option><option value="on">{t('softWrap')}</option>
        </select>
        {canPreview && <Button className="button" size="sm" type="button" aria-pressed={preview} onClick={() => setPreview(value => !value)}><Braces size={15} aria-hidden="true" />{t(preview ? 'code' : 'preview')}</Button>}
        {remove && <Button className="icon-button" shape="square" variant="ghost" type="button" onClick={remove} aria-label={t('removeFile')} title={t('removeFile')}><Trash2 size={17} aria-hidden="true" /></Button>}
      </div>
    </div>
    <div className="file-editor-content" hidden={showPreview}>
      <Suspense fallback={<Loading />}>
        <CodeEditor value={file.content} filename={file.name} tabs={tabs} tabSize={tabSize} wrap={wrap} showLineNumbers={prefs.lineNumbers} label={label} scrollLabel={t('editorViewport')} helpId={helpId} onChange={content => update({ content })} />
      </Suspense>
      <span className="editor-keyhint" id={helpId}>{t('editorKeyboardHelp')}</span>
    </div>
    {showPreview && <FilePreview filename={file.name} content={file.content} />}
  </section>
}
