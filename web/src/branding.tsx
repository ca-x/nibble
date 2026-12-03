import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { api, ApiError } from './api'
import type { SiteBranding } from './api'
import { usePreferences } from './preferences'
import { ErrorNote, Loading, Notice, useResource } from './ui'
import './branding.css'

const defaultLogo = '/nibble.png'
const maxLogoBytes = 512 * 1024
const logoTypes = 'image/png,image/jpeg,image/webp'

function asBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onerror = () => reject(reader.error)
    reader.onload = () => resolve(String(reader.result).split(',', 2)[1] ?? '')
    reader.readAsDataURL(file)
  })
}

export function SiteBrandingSettings({ refreshSession }: { refreshSession: () => void }) {
  const { t } = usePreferences()
  const settings = useResource<SiteBranding>('/admin/branding')
  const [saved, setSaved] = useState(false)
  return <div className="site-branding-panel">
    {settings.error != null && <ErrorNote error={settings.error} retry={settings.refresh} />}
    {saved && <Notice close={() => setSaved(false)}>{t('saved')}</Notice>}
    {settings.loading && !settings.data && <Loading />}
    {settings.data && <BrandingForm key={settings.data.revision} settings={settings.data} reload={settings.refresh} restoreFocus={saved} published={value => {
      settings.setData(value)
      refreshSession()
      setSaved(true)
    }} />}
  </div>
}

function BrandingForm({ settings, reload, restoreFocus, published }: {
  settings: SiteBranding; reload: () => void; restoreFocus: boolean; published: (value: SiteBranding) => void
}) {
  const { t } = usePreferences()
  const [name, setName] = useState(settings.name ?? '')
  const [logo, setLogo] = useState<{ file: File; preview: string } | null | undefined>()
  const [logoError, setLogoError] = useState(false)
  const [error, setError] = useState<unknown>()
  const [saving, setSaving] = useState(false)
  const fileInput = useRef<HTMLInputElement>(null)
  const filePicker = useRef<HTMLButtonElement>(null)
  const submit = useRef<HTMLButtonElement>(null)

  const preview = logo?.preview
  useEffect(() => { if (preview) return () => URL.revokeObjectURL(preview) }, [preview])
  useEffect(() => { if (restoreFocus) submit.current?.focus({ preventScroll: true }) }, [restoreFocus])

  async function save(event: FormEvent) {
    event.preventDefault()
    if (saving) return
    if (logoError) {
      filePicker.current?.focus()
      return
    }
    setSaving(true)
    setError(undefined)
    try {
      const image = logo === undefined ? { action: 'keep' } : logo === null ? { action: 'reset' } : { action: 'replace', data: await asBase64(logo.file) }
      published(await api<SiteBranding>('/admin/branding', { method: 'PUT', body: { name: name.trim() || null, revision: settings.revision, logo: image } }))
    } catch (failure) {
      setError(failure)
    } finally {
      setSaving(false)
    }
  }

  const source = preview || (logo === null ? defaultLogo : settings.logo_url)
  return <form className="setting-group setting-form site-branding" aria-labelledby="site-branding-title" onSubmit={event => void save(event)}>
    <h3 id="site-branding-title">{t('branding')}</h3>
    <div className="site-brand-preview" role="group" aria-label={t('siteBrandPreview')}>
      <img src={source} alt="" width={40} height={40} />
      <strong>{name.trim() || settings.default_name}</strong>
    </div>
    <label className="field"><span>{t('siteName')}</span><Input value={name} placeholder={settings.default_name} maxLength={60} onChange={event => setName(event.target.value)} disabled={saving} /></label>
    <div className="field">
      <span id="brand-logo-label">{t('siteLogo')}</span>
      <div className="cluster site-brand-file" role="group" aria-labelledby="brand-logo-label">
        <Button ref={filePicker} type="button" className="button" variant="secondary" aria-describedby="brand-logo-help" disabled={saving} onClick={() => fileInput.current?.click()}>{t('chooseSiteLogo')}</Button>
        {logo && <span className="site-brand-file-name" role="status">{logo.file.name}</span>}
      </div>
      <input ref={fileInput} type="file" id="brand-logo" hidden accept={logoTypes} disabled={saving} onChange={event => {
        const file = event.currentTarget.files?.[0]
        if (!file) return
        if (file.size > maxLogoBytes || (file.type && !logoTypes.split(',').includes(file.type))) {
          event.currentTarget.value = ''
          setLogo(undefined)
          setLogoError(true)
          return
        }
        setLogoError(false)
        setLogo({ file, preview: URL.createObjectURL(file) })
      }} />
      <small id="brand-logo-help" className={logoError ? 'site-brand-invalid' : undefined} role={logoError ? 'alert' : undefined}>{t('siteLogoHelp')}</small>
    </div>
    {error != null && <ErrorNote error={error} retry={error instanceof ApiError && error.status === 409 ? reload : undefined} />}
    <div className="cluster">
      <Button ref={submit} type="submit" className="button" variant="primary" disabled={saving}>{t('save')}</Button>
      {(settings.logo_url !== defaultLogo || logo) && logo !== null && <Button className="button" type="button" variant="secondary" disabled={saving} onClick={() => {
        if (fileInput.current) fileInput.current.value = ''
        setLogoError(false)
        setLogo(null)
      }}>{t('siteLogoReset')}</Button>}
    </div>
  </form>
}
