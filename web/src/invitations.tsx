import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { Copy, Trash2 } from 'lucide-react'
import { useState } from 'react'
import type { FormEvent } from 'react'
import { api } from './api'
import { usePreferences } from './preferences'
import { ConfirmDialog, copyText, ErrorNote, Loading, Notice, useResource } from './ui'
import type { ConfirmAction } from './ui'

type Invitation = { id: string; code: string | null; max_uses: number; uses: number; expires_at: number; revoked: boolean }

function defaultExpiration() {
  const date = new Date()
  date.setDate(date.getDate() + 7)
  return new Date(date.getTime() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16)
}

function signupLink(code: string) {
  const url = new URL('/signup', location.origin)
  url.hash = new URLSearchParams({ invite: code }).toString()
  return url.href
}

export function Invitations() {
  const { t, time } = usePreferences()
  const items = useResource<Invitation[]>('/admin/invitations')
  const [maxUses, setMaxUses] = useState('10')
  const [expiration, setExpiration] = useState(defaultExpiration)
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<string>()
  const [error, setError] = useState<unknown>()
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)

  async function create(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy) return
    setBusy(true)
    setError(undefined)
    setNotice(undefined)
    try {
      const invitation = await api<Invitation>('/admin/invitations', { method: 'POST', body: {
        max_uses: Number(maxUses), expires_at: Math.floor(new Date(expiration).valueOf() / 1000),
      } })
      items.setData([invitation, ...(items.data ?? [])])
      items.refresh()
      setNotice(t('invitationCreated'))
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  async function copy(url: string) {
    setError(undefined)
    try {
      await copyText(url)
      setNotice(t('copied'))
    } catch (failure) { setError(failure) }
  }

  return <>
    <form className="setting-group setting-form" onSubmit={event => void create(event)}>
      <h3>{t('newInvitation')}</h3>
      <label className="field"><span>{t('invitationLimit')}</span><Input type="number" min="0" max={Number.MAX_SAFE_INTEGER} step="1" value={maxUses} onChange={event => setMaxUses(event.target.value)} required aria-describedby="invitation-limit-help" /><small id="invitation-limit-help">{t('invitationLimitHelp')}</small></label>
      <label className="field"><span>{t('expires')}</span><Input type="datetime-local" value={expiration} onChange={event => setExpiration(event.target.value)} required /></label>
      <Button className="button" type="submit" variant="primary" disabled={busy}>{t('createInvitation')}</Button>
    </form>
    {notice && <Notice close={() => setNotice(undefined)}>{notice}</Notice>}
    {error != null && <ErrorNote error={error} />}
    {items.error != null && <ErrorNote error={items.error} retry={items.refresh} />}
    {items.loading && <Loading />}
    {items.data?.length === 0 && <p className="quiet">{t('noInvitations')}</p>}
    {!!items.data?.length && <ul className="setting-group setting-list invitation-list" aria-label={t('invitations')}>
      {items.data.map(invitation => {
        const expiry = new Date(invitation.expires_at * 1000).toISOString()
        const url = invitation.code && signupLink(invitation.code)
        return <li key={invitation.id}>
          <div>
            <strong>{t(invitation.revoked ? 'invitationRevoked' : url ? 'invitationActive' : 'invitationUnavailable')}</strong>
            <small>{invitation.uses} / {invitation.max_uses || t('invitationUnlimited')} · <time dateTime={expiry}>{time(expiry)}</time></small>
            {url && <code className="invitation-url" aria-label={t('invitationLink')}>{url}</code>}
          </div>
          <div className="invitation-actions cluster">
            {url && <Button className="button" type="button" onClick={() => void copy(url)}><Copy size={16} aria-hidden="true" />{t('copyInvitation')}</Button>}
            <Button className="button" type="button" variant="secondary-destructive" onClick={() => setConfirm({
              title: t('deleteInvitation'), body: t('deleteInvitationHelp'), label: t('delete'), destroy: true,
              action: async () => {
                await api(`/admin/invitations/${encodeURIComponent(invitation.id)}`, { method: 'DELETE' })
                items.refresh()
                setNotice(t('invitationDeleted'))
              },
            })}><Trash2 size={16} aria-hidden="true" />{t('delete')}</Button>
          </div>
        </li>
      })}
    </ul>}
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} />
  </>
}
