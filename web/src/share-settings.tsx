import { Button } from '@cloudflare/kumo/components/button'
import { Dialog } from '@cloudflare/kumo/components/dialog'
import { Input } from '@cloudflare/kumo/components/input'
import { Copy, Link2 } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { api, ApiError } from './api'
import { usePreferences } from './preferences'
import type { Message } from './preferences'
import { absoluteShareUrl } from './share-link'
import { ConfirmDialog, copyText, Empty, ErrorNote, Loading, Notice, useResource } from './ui'
import type { ConfirmAction } from './ui'

type Share = {
  id: string
  gist_id: string
  title: string
  revision: string
  created_at: string
  expires_at: string | null
  'password_protected': boolean
  version: string
  status: 'active' | 'expired' | 'unavailable'
}
type PasswordChange = { action: 'keep' | 'clear' } | { action: 'set'; value: string }
const sharesPath = '/settings/shares'
const labels = { active: 'shareActive', expired: 'shareExpired', unavailable: 'shareInactive' } as const

function sharePath(id: string) { return `${sharesPath}/${encodeURIComponent(id)}` }

function localTime(value?: string | null) {
  if (!value) return ''
  const date = new Date(value)
  return new Date(date.valueOf() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16)
}

function ShareDialog({ open, dismiss, restoreFocus, busy, title, description, children }: {
  open: boolean; dismiss: () => void; restoreFocus: () => void; busy?: boolean
  title: string; description: string; children: ReactNode
}) {
  return <Dialog.Root open={open} onOpenChange={(next, event) => {
    if (busy) event.cancel()
    else if (!next) dismiss()
  }} onOpenChangeComplete={next => { if (!next) restoreFocus() }}>
    <Dialog className="confirm share-dialog">
      <Dialog.Title>{title}</Dialog.Title>
      <Dialog.Description>{description}</Dialog.Description>
      {children}
    </Dialog>
  </Dialog.Root>
}

function ShareClose({ done, busy }: { done?: boolean; busy?: boolean }) {
  const { t } = usePreferences()
  return <Dialog.Close render={props => <Button {...props} className="button" disabled={busy}>{t(done ? 'shareClose' : 'cancel')}</Button>} />
}

function ShareUrl({ url, focus }: { url: string; focus?: boolean }) {
  const { t } = usePreferences()
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState<unknown>()

  return <div className="share-url">
    <Input label={t('shareLink')} readOnly value={url} autoFocus={focus} onFocus={event => event.currentTarget.select()} />
    <Button type="button" className="button" onClick={() => {
      setError(undefined)
      void copyText(url).then(() => setCopied(true)).catch(setError)
    }}><Copy size={16} aria-hidden="true" />{t('shareCopy')}</Button>
    {copied && <Notice>{t('copied')}</Notice>}
    {error != null && <ErrorNote error={error} />}
  </div>
}

function ShareForm({ share, save, reload, busy, setBusy }: {
  share?: Share
  save: (expires: string | null, change: PasswordChange) => Promise<void>
  reload?: () => Promise<void>
  busy: boolean; setBusy: (value: boolean) => void
}) {
  const { t } = usePreferences()
  const [draft, setDraft] = useState<string>()
  const [mode, setMode] = useState<PasswordChange['action']>('keep')
  const [conflict, setConflict] = useState(false)
  const [error, setError] = useState<unknown>()
  const [validation, setValidation] = useState<Message>()
  const unchanged = localTime(share?.expires_at)
  const expires = draft ?? unchanged
  const protectedLink = share?.['password_protected'] === true

  async function work(run: () => Promise<void>) {
    if (busy) return
    setBusy(true)
    setError(undefined)
    setValidation(undefined)
    try { await run() } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (conflict) return
    const value = String(new FormData(event.currentTarget).get('credential') ?? '')
    const change: PasswordChange = !share ? (value ? { action: 'set', value } : { action: 'keep' })
      : mode === 'set' ? { action: 'set', value } : { action: mode }
    if (change.action === 'set') {
      const bytes = new TextEncoder().encode(change.value).length
      if (bytes < 8 || bytes > 1024) { setValidation('sharePasswordLength'); return }
    }
    let deadline = share?.expires_at ?? null
    if (expires !== unchanged) {
      const parsed = expires ? new Date(expires) : null
      if (parsed && (!Number.isFinite(parsed.valueOf()) || parsed.valueOf() <= Date.now())) {
        setValidation('futureExpiry')
        return
      }
      deadline = parsed?.toISOString() ?? null
    }
    void work(async () => {
      try { await save(deadline, change) } catch (failure) {
        if (reload && failure instanceof ApiError && failure.status === 409) setConflict(true)
        else throw failure
      }
    })
  }

  return <form className="share-form" onSubmit={submit}>
    <div className="field"><Input type="datetime-local" label={t('expires')} description={t('shareExpiryHelp')}
      value={expires} onChange={event => setDraft(event.target.value === unchanged ? undefined : event.target.value)} disabled={busy} /></div>
    {share && <label className="field"><span>{t('sharePassword')}</span><select value={mode} disabled={busy} onChange={event => setMode(event.target.value as PasswordChange['action'])}>
      <option value="keep">{t(protectedLink ? 'shareKeepPassword' : 'shareNoPassword')}</option>
      {protectedLink && <option value="clear">{t('shareClearPassword')}</option>}
      <option value="set">{t('shareSetPassword')}</option>
    </select></label>}
    {(!share || mode === 'set') && <div className="field"><Input name="credential" type="password"
      label={t(share ? 'shareSetPassword' : 'sharePassword')} description={t('sharePasswordLength')}
      autoComplete="new-password" required={mode === 'set'} disabled={busy} /></div>}
    {validation && <p className="share-feedback" role="alert">{t(validation)}</p>}
    {error != null && <ErrorNote error={error} />}
    {conflict && <div className="error-note" role="alert"><span>{t('shareConflict')}</span>
      <Button className="button" size="sm" type="button" disabled={busy} onClick={() => void work(async () => {
        await reload?.()
        setMode('keep')
        setConflict(false)
      })}>{t('shareReload')}</Button>
    </div>}
    <div className="form-actions"><ShareClose busy={busy} />
      <Button variant="primary" className="button primary" type="submit" disabled={busy || conflict}>{t(share ? 'save' : 'shareCreate')}</Button>
    </div>
  </form>
}

export function CreateShareDialog({ path, open, dismiss, restoreFocus }: {
  path: string; open: boolean; dismiss: () => void; restoreFocus: () => void
}) {
  const { t } = usePreferences()
  const [busy, setBusy] = useState(false)
  const [url, setUrl] = useState<string>()
  const [visible, setVisible] = useState(false)

  return <ShareDialog open={open} busy={busy} title={t(url ? 'shareCreated' : 'shareCreate')}
    description={t('shareCreateHelp')} dismiss={() => { setVisible(false); setUrl(undefined); dismiss() }} restoreFocus={restoreFocus}>
    {open && (url ? <>
      {visible && <ShareUrl url={url} focus />}
      <div className="form-actions"><ShareClose done />
        {!visible && <Button variant="primary" className="button primary" type="button" autoFocus onClick={() => setVisible(true)}>{t('shareReveal')}</Button>}
      </div>
    </> : <ShareForm busy={busy} setBusy={setBusy} save={async (expires_at, change) => {
      const created = await api<{ share: Share; url: string }>(`${path}/shares`, {
        method: 'POST', body: { expires_at, 'password': change.action === 'set' ? change.value : null },
      })
      setUrl(absoluteShareUrl(created.url, created.share.id))
    }} />)}
  </ShareDialog>
}

export function ShareSettings() {
  const { t, time } = usePreferences()
  const items = useResource<Share[]>(sharesPath)
  const [edit, setEdit] = useState<Share>()
  const [view, setView] = useState<{ title: string; result: Promise<{ url: string } | { error: unknown }> }>()
  const [busy, setBusy] = useState(false)
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const [notice, setNotice] = useState<Message>()
  const heading = useRef<HTMLHeadingElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)

  function restoreFocus() { (trigger.current?.isConnected ? trigger.current : heading.current)?.focus() }

  return <>
    <h2 ref={heading} tabIndex={-1}>{t('shareLinks')}</h2>
    <p className="settings-description">{t('shareManageHelp')}</p>
    {items.error != null && <ErrorNote error={items.error} retry={items.refresh} />}
    {items.loading && !items.data && <Loading />}
    {notice && <Notice close={() => setNotice(undefined)}>{t(notice)}</Notice>}
    {items.data?.length === 0 && <Empty icon={<Link2 size={24} />} title={t('shareNoLinks')} />}
    {!!items.data?.length && <ul className="setting-group share-list" aria-label={t('shareLinks')}>
      {items.data.map(share => <li key={share.id}>
        <div className="share-row-info"><strong>{share.title}</strong>
          <small>{t(labels[share.status])}{share['password_protected'] && ` · ${t('shareProtected')}`}</small>
          <small>{t('shareRevision')} <code title={share.revision}>{share.revision.slice(0, 12)}</code> · {t('expires')} {share.expires_at
            ? <time dateTime={share.expires_at}>{time(share.expires_at)}</time> : t('expireNever')}</small>
        </div>
        <div className="share-row-actions">
          {share.status === 'active' && <Button size="sm" className="button small" type="button" onClick={event => {
            trigger.current = event.currentTarget
            const result = api<{ url: string }>(`${sharePath(share.id)}/url`, { method: 'POST' })
              .then(response => ({ url: absoluteShareUrl(response.url, share.id) }))
              .catch((error: unknown) => ({ error }))
            setView({ title: share.title, result })
          }}>{t('shareReveal')}</Button>}
          {share.status !== 'unavailable' && <Button size="sm" className="button small" type="button" onClick={event => {
            trigger.current = event.currentTarget
            setEdit(share)
          }}>{t('edit')}</Button>}
          <Button size="sm" variant="secondary-destructive" className="button small danger-text" type="button" onClick={event => {
            trigger.current = event.currentTarget
            setConfirm({ title: t('shareRevokeQuestion'), body: t('shareRevokeHelp'), label: t('shareRevoke'), destroy: true, action: async () => {
              await api(sharePath(share.id), { method: 'DELETE' })
              trigger.current = null
              items.setData(items.data?.filter(item => item.id !== share.id) ?? [])
              setNotice('shareRevoked')
              items.refresh()
            } })
          }}>{t('shareRevoke')}</Button>
        </div>
      </li>)}
    </ul>}
    <ShareDialog open={Boolean(view)} title={t('shareLink')} description={view?.title ?? ''} dismiss={() => setView(undefined)} restoreFocus={restoreFocus}>
      {view && <RevealedUrl result={view.result} />}
      <div className="form-actions"><ShareClose done /></div>
    </ShareDialog>
    <ShareDialog open={Boolean(edit)} title={t('shareEdit')} description={edit?.title ?? ''} busy={busy} dismiss={() => setEdit(undefined)} restoreFocus={restoreFocus}>
      {edit && <ShareForm share={edit} busy={busy} setBusy={setBusy} reload={async () => {
        const updated = await api<Share[]>(sharesPath)
        items.setData(updated)
        const current = updated.find(item => item.id === edit.id)
        if (!current || current.status === 'unavailable') throw new ApiError(404)
        setEdit(current)
      }} save={async (expires_at, change) => {
        const saved = await api<Share>(sharePath(edit.id), { method: 'PATCH', body: { version: edit.version, expires_at, 'password': change } })
        items.setData(items.data?.map(item => item.id === saved.id ? saved : item) ?? [saved])
        setEdit(undefined)
        setNotice('saved')
        items.refresh()
      }} />}
    </ShareDialog>
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} restoreFocus={restoreFocus} />
  </>
}

function RevealedUrl({ result }: { result: Promise<{ url: string } | { error: unknown }> }) {
  const [data, setData] = useState<Awaited<typeof result>>()
  useEffect(() => {
    let active = true
    void result.then(value => { if (active) setData(value) })
    return () => { active = false }
  }, [result])
  if (!data) return <Loading />
  return 'url' in data ? <ShareUrl url={data.url} /> : <ErrorNote error={data.error} />
}
