import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { KeyRound } from 'lucide-react'
import { useId, useState } from 'react'
import type { FormEvent } from 'react'
import { api } from '../api'
import type { User } from '../api'
import { usePreferences } from '../preferences'
import { ConfirmDialog, ErrorNote, Loading, useResource } from '../ui'
import type { ConfirmAction } from '../ui'
import { createPasskey, getPasskey, supportsPasskeys } from './passkey-browser'

type SignInProps = { onAuthenticated: (user: User) => void; disabled?: boolean }
type MfaMethods = { totp: boolean; passkey: boolean }
type PasskeyEntry = { id: string; name: string; created_at: string; last_used_at: string | null }
type PasskeyList = { rp_id: string | null; credentials: PasskeyEntry[] }

const loginPath = '/auth/passkey'
const mfaPath = '/auth/mfa/passkey'
const settingsPath = '/settings/passkeys'

export function PasskeySignIn(props: SignInProps) {
  if (!supportsPasskeys()) return null
  return <div className="auth-providers"><PasskeyButton {...props} path={loginPath} /></div>
}

function PasskeyButton({ onAuthenticated, disabled, path }: SignInProps & { path: typeof loginPath | typeof mfaPath }) {
  const { t } = usePreferences()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()

  async function verify() {
    setBusy(true)
    setError(undefined)
    try {
      const { publicKey } = await api<{ publicKey: PublicKeyCredentialRequestOptionsJSON }>(`${path}/begin`, { method: 'POST' })
      const credential = await getPasskey(publicKey)
      onAuthenticated(await api<User>(`${path}/finish`, { method: 'POST', body: credential }))
    } catch (failure) {
      setError(failure)
    } finally {
      setBusy(false)
    }
  }

  return <>
    <Button className="button" type="button" disabled={busy || disabled} onClick={() => void verify()}>
      <KeyRound size={16} aria-hidden="true" />{t(busy ? 'loading' : path === loginPath ? 'passkeySignIn' : 'passkeyVerify')}
    </Button>
    {error != null && <PasskeyError error={error} />}
  </>
}

export function MfaForm({ onAuthenticated }: SignInProps) {
  const { t } = usePreferences()
  const methods = useResource<MfaMethods>('/auth/mfa/methods')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()

  async function verifyCode(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const code = new FormData(event.currentTarget).get('code')
    setBusy(true)
    setError(undefined)
    try {
      onAuthenticated(await api<User>('/auth/mfa', { method: 'POST', body: { code } }))
    } catch (failure) {
      setError(failure)
    } finally {
      setBusy(false)
    }
  }

  if (methods.error != null) return <ErrorNote error={methods.error} retry={methods.refresh} />
  if (!methods.data) return <Loading />
  const canUsePasskey = methods.data.passkey && supportsPasskeys()
  return <>
    {methods.data.totp && <>
      <p>{t('twoFactorSignInHelp')}</p>
      <form method="post" onSubmit={event => void verifyCode(event)}>
        <label className="field"><span>{t('authenticatorCode')}</span><Input name="code" autoComplete="one-time-code" autoCapitalize="off" spellCheck={false} required maxLength={64} /></label>
        <Button variant="primary" type="submit" className="button primary" disabled={busy}>{t(busy ? 'loading' : 'twoFactorSignIn')}</Button>
      </form>
      {error != null && <ErrorNote error={error} />}
    </>}
    {canUsePasskey && <div className="auth-providers"><PasskeyButton path={mfaPath} onAuthenticated={onAuthenticated} disabled={busy} /></div>}
    {!methods.data.totp && !canUsePasskey && <p role="alert">{t('passkeyUnavailable')}</p>}
  </>
}

export function PasskeySettings() {
  const heading = useId()
  const { lang, t } = usePreferences()
  const list = useResource<PasskeyList>(settingsPath)
  const [error, setError] = useState<unknown>()
  const [busy, setBusy] = useState(false)
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null)
  const available = list.data?.rp_id && supportsPasskeys()

  async function register(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const form = event.currentTarget
    const name = new FormData(form).get('name')
    setBusy(true)
    setError(undefined)
    try {
      const { publicKey } = await api<{ publicKey: PublicKeyCredentialCreationOptionsJSON }>(`${settingsPath}/begin`, { method: 'POST' })
      const credential = await createPasskey(publicKey)
      await api(`${settingsPath}/finish`, { method: 'POST', body: { name, credential } })
      form.reset()
      list.refresh()
    } catch (failure) {
      setError(failure)
    } finally {
      setBusy(false)
    }
  }

  function revoke(entry: PasskeyEntry) {
    setConfirm({
      title: t('passkeyRevokeQuestion'), body: entry.name, label: t('revoke'), destroy: true,
      action: async () => {
        await api(`${settingsPath}/${encodeURIComponent(entry.id)}`, { method: 'DELETE' })
        list.refresh()
      },
    })
  }

  return <section className="setting-group" aria-labelledby={heading}>
    <div className="setting-group-heading"><h3 id={heading}>{t('passkeys')}</h3></div>
    {list.data && list.data.credentials.length > 0 && <ul className="setting-list">
      {list.data.credentials.map(entry => <li key={entry.id}>
        <KeyRound size={18} aria-hidden="true" />
        <div><strong>{entry.name}</strong><small>
          {t(entry.last_used_at ? 'passkeyLastUsed' : 'created')} <time dateTime={entry.last_used_at ?? entry.created_at}>
            {new Date(entry.last_used_at ?? entry.created_at).toLocaleDateString(lang)}
          </time>
        </small></div>
        <Button className="button small" size="sm" type="button" disabled={busy} aria-label={`${t('revoke')} ${entry.name}`} onClick={() => revoke(entry)}>{t('revoke')}</Button>
      </li>)}
    </ul>}
    <div className="authenticator-settings">
      {list.loading && !list.data && <Loading />}
      {list.error != null && <ErrorNote error={list.error} retry={list.refresh} />}
      {list.data && (available ? <form className="authenticator-form" method="post" onSubmit={event => void register(event)}>
        <label className="field"><span>{t('passkeyName')} <small>{t('optional')}</small></span><Input name="name" maxLength={80} /></label>
        <Button className="button" type="submit" disabled={busy}>{t(busy ? 'loading' : 'passkeyAdd')}</Button>
      </form> : <p className="quiet">{t('passkeyUnavailable')}</p>)}
      {error != null && <PasskeyError error={error} />}
    </div>
    <ConfirmDialog confirm={confirm} dismiss={() => setConfirm(null)} />
  </section>
}

function PasskeyError({ error }: { error: unknown }) {
  const { t } = usePreferences()
  if (error instanceof DOMException && error.name === 'NotAllowedError') {
    return <p role="status">{t('passkeyCanceled')}</p>
  }
  return <ErrorNote error={error} />
}
