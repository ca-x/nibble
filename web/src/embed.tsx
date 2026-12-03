import { Button } from '@cloudflare/kumo/components/button'
import { Dialog } from '@cloudflare/kumo/components/dialog'
import { ArrowUpRight, Code2, FileQuestion } from 'lucide-react'
import { useRef, useState } from 'react'
import { Link, useParams, useSearchParams } from 'react-router-dom'
import { gistApi } from './api'
import type { Gist } from './api'
import { BinaryPanel, FilePanel } from './files'
import { usePreferences } from './preferences'
import type { Theme } from './preferences'
import { copyText, Empty, ErrorNote, Loading, useResource } from './ui'

const themes: Theme[] = ['system', 'light', 'dark']

export function EmbedDialog({ gist, open, dismiss, copied, restoreFocus }: {
  gist: Gist; open: boolean; dismiss: () => void; copied: () => void; restoreFocus: () => void
}) {
  const { t } = usePreferences()
  const [file, setFile] = useState('')
  const [theme, setTheme] = useState<Theme>('system')
  const [error, setError] = useState<unknown>()
  const layer = useRef<HTMLDivElement>(null)
  const files = [...Object.keys(gist.files), ...(gist.binary_files ?? [])]
  const url = new URL(`/embed/${encodeURIComponent(gist.id)}`, location.origin)
  if (files.includes(file)) url.searchParams.set('file', file)
  if (theme !== 'system') url.searchParams.set(theme, '')
  const code = `<iframe src="${url.href.replaceAll('&', '&amp;')}" title="Nibble snippet" width="100%" height="400" loading="lazy"></iframe>`

  async function copy() {
    setError(undefined)
    try {
      await copyText(code)
      copied()
      dismiss()
    } catch (failure) { setError(failure) }
  }

  return <div ref={layer} className="embed-dialog-layer"><Dialog.Root open={open} onOpenChange={next => {
    if (!next) {
      setError(undefined)
      dismiss()
    }
  }} onOpenChangeComplete={next => { if (!next) restoreFocus() }}>
    <Dialog className="confirm embed-dialog" container={layer}>
      <Dialog.Title>{t('embedSnippet')}</Dialog.Title>
      <label className="field"><span>{t('files')}</span>
        <select value={files.includes(file) ? file : ''} onChange={event => setFile(event.target.value)}>
          <option value="">{t('embedAllFiles')}</option>
          {files.map(filename => <option key={filename} value={filename}>{filename}</option>)}
        </select>
      </label>
      <label className="field"><span>{t('embedTheme')}</span>
        <select value={theme} onChange={event => setTheme(event.target.value as Theme)}>
          {themes.map(option => <option key={option} value={option}>{t(option)}</option>)}
        </select>
      </label>
      <label className="field"><span>{t('embedCode')}</span><textarea readOnly rows={3} value={code} /></label>
      {error != null && <ErrorNote error={error} />}
      <div className="form-actions">
        <Dialog.Close render={props => <Button {...props} className="button">{t('cancel')}</Button>} />
        <Button className="button" variant="primary" type="button" onClick={() => void copy()}>{t('copyEmbed')}</Button>
      </div>
    </Dialog>
  </Dialog.Root></div>
}

export function Embed() {
  const { id } = useParams()
  const [search] = useSearchParams()
  const { t } = usePreferences()
  const view = useResource<Gist>(id ? gistApi(id) : null, 'omit')
  if (view.error != null) return <ErrorNote error={view.error} retry={view.refresh} />
  if (!view.data) return <Loading />
  const gist = view.data
  const file = search.get('file') || null
  const text = Object.entries(gist.files).filter(([name]) => file === null || file === name)
  const binary = (gist.binary_files ?? []).filter(name => file === null || file === name)
  if (gist.visibility === 'private' || (file !== null && text.length + binary.length === 0)) {
    return <main className="embed"><Empty icon={<FileQuestion size={24} />} title={t('notFound')} /></main>
  }
  return <main className="embed">
    <header><Link to={`/gists/${encodeURIComponent(gist.id)}`} target="_blank" rel="noreferrer"><Code2 size={18} aria-hidden="true" />{gist.title}<ArrowUpRight size={16} aria-hidden="true" /></Link></header>
    {text.map(([filename, content]) => <FilePanel key={filename} id={gist.id} filename={filename} content={content} embedded />)}
    {binary.map(filename => <BinaryPanel key={filename} id={gist.id} filename={filename} embedded />)}
  </main>
}
