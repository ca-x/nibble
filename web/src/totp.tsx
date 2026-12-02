import { Input } from '@cloudflare/kumo/components/input'
import { Button } from '@cloudflare/kumo/components/button'
import { Check, Copy, ShieldCheck } from 'lucide-react'
import { useEffect, useState } from 'react'
import type { FormEvent } from 'react'
import { api } from './api'
import { usePreferences } from './preferences'
import { copyText, ErrorNote, Loading, Notice, useResource } from './ui'

type Status = { enabled: boolean; recovery_codes_remaining: number }
type Setup = { secret: string; uri: string; expires_in: number }
type Mode = 'recovery' | 'disable'

export function AuthenticatorSettings() {
  const { lang, t } = usePreferences()
  const [setup, setSetup] = useState<Setup | null>(null)
  const [mode, setMode] = useState<Mode | null>(null)
  const [recoveryCodes, setRecoveryCodes] = useState<string[]>([])
  const [code, setCode] = useState('')
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState<unknown>()
  const [busy, setBusy] = useState(false)
  const status = useResource<Status>('/settings/totp')

  async function work(action: () => Promise<void>) {
    if (busy) return
    setBusy(true)
    setError(undefined)
    try { await action() } catch (failure) { setError(failure) } finally { setBusy(false) }
  }

  function changeMode(next: Mode | null) {
    setMode(next)
    setCode('')
    setError(undefined)
  }

  function create() {
    setCopied(false)
    setCode('')
    void work(async () => setSetup(await api<Setup>('/settings/totp/setup', { method: 'POST' })))
  }

  async function submit(event: FormEvent) {
    event.preventDefault()
    await work(async () => {
      if (mode === 'disable') {
        await api('/settings/totp', { method: 'DELETE', body: { code: code.trim() } })
        setRecoveryCodes([])
        status.setData({ enabled: false, recovery_codes_remaining: 0 })
      } else {
        const suffix = mode === 'recovery' ? 'recovery' : 'confirm'
        const { recovery_codes } = await api<{ recovery_codes: string[] }>(`/settings/totp/${suffix}`, { method: 'POST', body: { code: code.trim() } })
        setRecoveryCodes(recovery_codes)
        status.setData({ enabled: true, recovery_codes_remaining: recovery_codes.length })
        setCopied(false)
      }
      setSetup(null)
      changeMode(null)
      status.refresh()
    })
  }

  const active = status.data?.enabled
  const remaining = status.data?.recovery_codes_remaining ?? 0
  const remainingText = lang === 'zh' ? `剩余 ${remaining} 个恢复码。` : `${remaining} recovery ${remaining === 1 ? 'code' : 'codes'} remaining.`

  return <section className="setting-group" aria-labelledby="two-factor-title">
    <div className="setting-group-heading"><h3 id="two-factor-title">{t('twoFactor')}</h3></div>
    <div className="authenticator-settings">
      {status.error != null && <ErrorNote error={status.error} retry={status.refresh} />}
      {error != null && <ErrorNote error={error} />}
      {status.loading && !status.data && <Loading />}
      {active !== undefined && <>
        <div className="section-head"><strong>{t(active ? 'twoFactorOn' : 'twoFactorOff')}</strong>{active && <ShieldCheck size={19} className="feature-on" aria-hidden="true" />}</div>
        <p className="quiet">{active ? remainingText : t('twoFactorHelp')}</p>
        {!active && !setup && <Button type="button" className="button" disabled={busy} onClick={create}>{t('enableTwoFactor')}</Button>}
        {active && !mode && <div className="cluster"><Button type="button" className="button" disabled={busy} onClick={() => changeMode('recovery')}>{t('recoveryReplace')}</Button><Button variant="secondary-destructive" type="button" className="button danger-text" disabled={busy} onClick={() => changeMode('disable')}>{t('disableTwoFactor')}</Button></div>}
      </>}
      {recoveryCodes.length > 0 && <div className="recovery-codes">
        <Notice close={() => { setRecoveryCodes([]); setCopied(false) }}>{t('recoveryHelp')}</Notice>
        <ul>{recoveryCodes.map(item => <li key={item}><code>{item}</code></li>)}</ul>
        <Button type="button" className="button" onClick={() => void copyText(recoveryCodes.join('\n')).then(() => setCopied(true)).catch(setError)}><Copy size={16} aria-hidden="true" />{t(copied ? 'copied' : 'copy')}</Button>
      </div>}
      {(setup || mode) && <form className="authenticator-form" onSubmit={event => void submit(event)}>
        {setup && <SetupDetails setup={setup} />}
        {mode && <p className="quiet">{t(mode === 'recovery' ? 'recoveryReplaceHelp' : 'twoFactorDisableHelp')}</p>}
        <label className="field"><span>{t('authenticatorCode')}</span><Input value={code} onChange={event => setCode(event.target.value)} autoComplete="one-time-code" inputMode={setup ? 'numeric' : undefined} pattern={setup ? '[0-9]{6}' : undefined} required maxLength={64} /></label>
        {setup && <small className="quiet">{t('authenticatorConfirmHelp')}</small>}
        <div className="form-actions"><Button className="button" type="button" onClick={() => { setSetup(null); changeMode(null) }}>{t('cancel')}</Button><Button variant={mode === 'disable' ? 'destructive' : 'primary'} className="button" type="submit" disabled={busy}>{t(mode === 'disable' ? 'disableTwoFactor' : mode === 'recovery' ? 'recoveryReplace' : 'twoFactorVerify')}</Button></div>
      </form>}
    </div>
  </section>
}

function SetupDetails({ setup }: { setup: Setup }) {
  const { t } = usePreferences()
  const [image, setImage] = useState<string>()
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState<unknown>()
  useEffect(() => {
    let current = true
    void import('qrcode').then(({ toDataURL }) => toDataURL(setup.uri, { width: 192, margin: 2 }))
      .then(value => { if (current) setImage(value) })
      .catch(() => { /* Manual setup remains available. */ })
    return () => { current = false }
  }, [setup.uri])
  return <div className="authenticator-setup">
    {image && <img src={image} width="192" height="192" alt={t('twoFactorQr')} />}
    <div><p>{t('twoFactorScan')}</p><span>{t('twoFactorKey')}</span><code>{setup.secret}</code>
      <Button size="sm" type="button" className="button small" onClick={() => void copyText(setup.secret).then(() => setCopied(true)).catch(setError)}>{copied ? <Check size={16} aria-hidden="true" /> : <Copy size={16} aria-hidden="true" />}{t(copied ? 'copied' : 'copy')}</Button>
      {error != null && <ErrorNote error={error} />}
    </div>
  </div>
}
