import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { ArrowLeft, Braces, FileCode2, FileUp, Plus, Trash2 } from 'lucide-react'
import { lazy, Suspense, useId, useRef, useState } from 'react'
import type { ChangeEvent, DragEvent, FormEvent } from 'react'
import { useNavigate, useParams } from 'react-router-dom'
import { api, gistApi } from './api'
import type { Gist, GistInput, Visibility } from './api'
import { FilePreview, filenameLanguage } from './files'
import { usePreferences } from './preferences'
import type { Message } from './preferences'
import { ButtonLink, ErrorNote, Loading, useResource } from './ui'

type FileEdit = { name: string; content: string }
type DraftFile = FileEdit & { id: string; pristineStarter?: boolean }
const fileSizeLimit = 2 * 1024 * 1024
const CodeEditor = lazy(() => import('./code-editor'))

function emptyFile(): DraftFile {
  return { id: globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random()}`, name: '', content: '' }
}

export function Editor({ allowUpload = true }: { allowUpload?: boolean }) {
  const { id } = useParams()
  const detail = useResource<Gist>(id ? gistApi(id) : null)
  if (detail.error != null) return <div className="page-width"><ErrorNote error={detail.error} retry={detail.refresh} /></div>
  if (id && !detail.data) return <div className="page-width"><Loading /></div>
  if (detail.data?.binary_files?.length) return <BinaryRestriction id={detail.data.id} />
  return <EditForm key={id ?? 'new'} original={detail.data} allowUpload={allowUpload} />
}

function BinaryRestriction({ id }: { id: string }) {
  const { t } = usePreferences()
  return <section className="page-width edit-screen">
    <ButtonLink variant="ghost" className="button subtle back" to={`/gists/${encodeURIComponent(id)}`}><ArrowLeft size={17} aria-hidden="true" />{t('back')}</ButtonLink>
    <h1>{t('editSnippet')}</h1>
    <p>{t('binaryEditing')}</p>
  </section>
}

function EditForm({ original, allowUpload }: { original?: Gist; allowUpload: boolean }) {
  const { t } = usePreferences()
  const go = useNavigate()
  const [title, setTitle] = useState(original?.title ?? '')
  const [description, setDescription] = useState(original?.description ?? '')
  const [visibility, setVisibility] = useState<Visibility>(original?.visibility ?? 'private')
  const [topics, setTopics] = useState(original?.topics.join(', ') ?? '')
  const [message, setMessage] = useState('')
  const [expires, setExpires] = useState(() => {
    if (!original?.expires_at) return ''
    const date = new Date(original.expires_at)
    return Number.isFinite(date.valueOf()) ? new Date(date.valueOf() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16) : ''
  })
  const [files, setFiles] = useState<DraftFile[]>(() => original
    ? Object.entries(original.files).map(([name, content]) => ({ ...emptyFile(), name, content }))
    : [{ ...emptyFile(), name: 'snippet.md', pristineStarter: true }])
  const [localError, setLocalError] = useState<Message>()
  const [remoteError, setRemoteError] = useState<unknown>()
  const [pending, setPending] = useState(false)
  const [dragging, setDragging] = useState(false)
  const fileInput = useRef<HTMLInputElement>(null)
  const fieldId = useRef(0)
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
    if (!allowUpload || !list?.length) return
    setLocalError(undefined)
    try {
      const entries = await Promise.all(Array.from(list, async file => {
        if (file.size > fileSizeLimit) throw new RangeError('File too large')
        const content = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer())
        if (content.includes('\0')) throw new TypeError('File contains binary data')
        return { ...emptyFile(), name: file.name, content }
      }))
      setFiles(previous => previous[0]?.pristineStarter
        ? [...entries, ...previous.slice(1)]
        : [...previous, ...entries])
    } catch (failure) { setLocalError(failure instanceof RangeError ? 'fileTooLarge' : 'fileCannotRead') }
  }

  async function save(event: FormEvent) {
    event.preventDefault()
    if (pending) return
    setLocalError(undefined)
    setRemoteError(undefined)
    const names = files.map(file => file.name.trim())
    if (names.includes('')) { setLocalError('noNamedFile'); return }
    if (new Set(names).size !== names.length) { setLocalError('duplicateFile'); return }
    const body: GistInput = {
      title: title.trim(), description, visibility,
      topics: [...new Set(topics.split(/[,，]/).map(topic => topic.trim()).filter(Boolean))],
      files: Object.fromEntries(files.map((file, index) => [names[index], file.content])),
      revision: original?.revision, version: original?.version, message: message.trim() || undefined,
      expires_at: expires ? new Date(expires).toISOString() : undefined,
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

  return <section className="page-width edit-screen" aria-labelledby="edit-title">
    <ButtonLink variant="ghost" className="button subtle back" to={back}><ArrowLeft size={17} aria-hidden="true" />{t('back')}</ButtonLink>
    <h1 id="edit-title">{t(original ? 'editSnippet' : 'new')}</h1>
    <form onSubmit={event => void save(event)}>
      <div className="editor-fields">
        <label className="field"><span>{t('title')}</span><Input value={title} onChange={event => setTitle(event.target.value)} placeholder={t('titlePlaceholder')} required maxLength={160} autoComplete="off" /></label>
        <label className="field"><span>{t('visibility')}</span><select value={visibility} onChange={event => setVisibility(event.target.value as Visibility)}>
          {(['private', 'unlisted', 'public'] as const).map(option => <option key={option} value={option}>{t(option)}</option>)}
        </select></label>
        <label className="field span-full"><span>{t('description')} <small>{t('optional')}</small></span><Input value={description} onChange={event => setDescription(event.target.value)} placeholder={t('descriptionPlaceholder')} maxLength={1000} /></label>
        <label className="field"><span>{t('expires')} <small>{t('optional')}</small></span><Input type="datetime-local" value={expires} onChange={event => setExpires(event.target.value)} aria-describedby="expiration-help" required={Boolean(original?.expires_at)} /><small id="expiration-help">{t('expirationHint')}</small></label>
        <label className="field span-full"><span>{t('topics')}</span><Input value={topics} onChange={event => setTopics(event.target.value)} autoComplete="off" aria-describedby="topic-help" /><small id="topic-help">{t('topicHelp')}</small></label>
      </div>
      <div className={`file-editor-list${dragging ? ' is-dragging' : ''}`} onDragOver={event => {
        if (allowUpload && event.dataTransfer.types.includes('Files')) { event.preventDefault(); setDragging(true) }
      }} onDragLeave={event => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setDragging(false)
      }} onDrop={drop}>
        <div className="section-head"><h2>{t('files')}</h2><div className="cluster">
          {allowUpload && <><input ref={fileInput} type="file" multiple hidden onChange={onFiles} />
          <Button className="button" type="button" onClick={() => fileInput.current?.click()}><FileUp size={17} aria-hidden="true" />{t('uploadFile')}</Button></>}
          <Button className="button" type="button" onClick={() => { fieldId.current += 1; setFiles(previous => [...previous, { ...emptyFile(), id: `added-${fieldId.current}` }]) }}><Plus size={17} aria-hidden="true" />{t('addFile')}</Button>
        </div></div>
        {files.map(file => <FileEditor key={file.id} file={file} update={patch => setFile(file.id, patch)} remove={files.length > 1 ? () => setFiles(previous => previous.filter(item => item.id !== file.id)) : undefined} />)}
        {allowUpload && <p className="quiet drop-instruction">{t('fileDrop')}</p>}
      </div>
      {original && <label className="field"><span>{t('commitMessage')} <small>{t('optional')}</small></span><Input value={message} onChange={event => setMessage(event.target.value)} maxLength={400} /></label>}
      {localError && <p className="error-note" role="alert">{t(localError)}</p>}
      {remoteError != null && <ErrorNote error={remoteError} />}
      <div className="form-actions"><ButtonLink className="button" to={back}>{t('cancel')}</ButtonLink><Button className="button" variant="primary" type="submit" disabled={pending}>{t(pending && !original ? 'creating' : original ? 'save' : 'create')}</Button></div>
    </form>
  </section>
}

function FileEditor({ file, update, remove }: { file: DraftFile; update: (patch: Partial<FileEdit>) => void; remove?: () => void }) {
  const { prefs, t } = usePreferences()
  const [preview, setPreview] = useState(false)
  const helpId = useId()
  const language = filenameLanguage(file.name)?.name
  const canPreview = language === 'Markdown' || language === 'CSV' || language === 'TSV'
  const showPreview = canPreview && preview
  const label = file.name.trim() ? `${t('fileContent')} (${file.name.trim()})` : t('fileContent')

  return <section className="file-panel editor-panel" aria-label={file.name || t('files')}>
    <div className="file-bar"><label className="file-name-field"><FileCode2 size={17} aria-hidden="true" /><span className="sr-only">{t('filename')}</span><Input value={file.name} onChange={event => update({ name: event.target.value })} placeholder={t('filename')} required autoComplete="off" spellCheck={false} /></label>
      <div className="file-actions">
        {canPreview && <Button className="button" size="sm" type="button" aria-pressed={preview} onClick={() => setPreview(value => !value)}><Braces size={15} aria-hidden="true" />{t(preview ? 'code' : 'preview')}</Button>}
        {remove && <Button className="icon-button" shape="square" variant="ghost" type="button" onClick={remove} aria-label={t('removeFile')} title={t('removeFile')}><Trash2 size={17} aria-hidden="true" /></Button>}
      </div>
    </div>
    <div className="file-editor-content" hidden={showPreview}>
      <Suspense fallback={<Loading />}>
        <CodeEditor value={file.content} filename={file.name} indent={prefs.indent} showLineNumbers={prefs.lineNumbers} label={label} scrollLabel={t('editorViewport')} helpId={helpId} onChange={content => update({ content })} />
      </Suspense>
      <span className="editor-keyhint" id={helpId}>{t('editorKeyboardHelp')}</span>
    </div>
    {showPreview && <FilePreview filename={file.name} content={file.content} />}
  </section>
}
