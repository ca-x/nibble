import { Button, LinkButton } from '@cloudflare/kumo/components/button'
import type { LinkButtonProps } from '@cloudflare/kumo/components/button'
import { Dialog } from '@cloudflare/kumo/components/dialog'
import BoringAvatar from 'boring-avatars'
import { AlertCircle, Archive, EyeOff, Globe2, LoaderCircle, Lock, Moon, Sun, X } from 'lucide-react'
import { useCallback, useEffect, useState, useSyncExternalStore } from 'react'
import type { ReactNode } from 'react'
import { useHref, useLinkClickHandler } from 'react-router-dom'
import type { To } from 'react-router-dom'
import { ApiError, api } from './api'
import type { Visibility } from './api'
import { usePreferences } from './preferences'
import type { Message } from './preferences'

export function ButtonLink({ to, target, onClick, variant = 'secondary', ...props }: Omit<LinkButtonProps, 'href'> & { to: To }) {
  const href = useHref(to)
  const navigate = useLinkClickHandler(to, { target })
  return <LinkButton {...props} variant={variant} href={href} target={target} onClick={event => {
    onClick?.(event)
    if (!event.defaultPrevented) navigate(event)
  }} />
}

export function useResource<T>(path: string | null, credentials: RequestCredentials = 'same-origin') {
  const [version, setVersion] = useState(0)
  const [cache, setCache] = useState<{ path: string; credentials: RequestCredentials; data?: T; error?: unknown; version: number }>()

  useEffect(() => {
    if (!path) return
    const controller = new AbortController()
    api<T>(path, { signal: controller.signal, credentials }).then(data => {
      if (!controller.signal.aborted) setCache({ path, data, version, credentials })
    }).catch(error => {
      if (!controller.signal.aborted) setCache(previous => ({
        path, error, version, credentials,
        data: previous?.path === path && previous.credentials === credentials ? previous.data : undefined,
      }))
    })
    return () => controller.abort()
  }, [path, version, credentials])

  const refresh = useCallback(() => setVersion(current => current + 1), [])
  function setData(data: T) {
    if (path) setCache({ path, data, version, credentials })
  }

  const current = cache?.path === path && cache.credentials === credentials ? cache : undefined
  return { data: current?.data, error: current?.error, loading: path !== null && current?.version !== version, refresh, setData }
}

export function errorMessage(error: unknown, t: (key: Message) => string, lang: 'en' | 'zh') {
  if (!(error instanceof ApiError)) return t('error')
  if (error.status === 401) return t('unauthorized')
  if (error.status === 403) return t('forbidden')
  if (error.status === 404) return t('notFound')
  if (error.status === 409) return t('requestConflict')
  if (error.status === 502 || error.status === 503) return t('providerError')
  return (lang === 'en' && error.status < 500 && error.detail) || t('error')
}

export function ErrorNote({ error, retry }: { error: unknown; retry?: () => void }) {
  const { t, lang } = usePreferences()
  return <div className="error-note" role="alert">
    <AlertCircle size={17} aria-hidden="true" />
    <span>{errorMessage(error, t, lang)}</span>
    {retry && <Button size="sm" className="button small" onClick={retry}>{t('retry')}</Button>}
  </div>
}

export function Notice({ children, close }: { children: ReactNode; close?: () => void }) {
  const { t } = usePreferences()
  return <div className="notice" role="status">
    <span>{children}</span>
    {close && <Button variant="ghost" shape="square" type="button" className="icon-button" title={t('cancel')} aria-label={t('cancel')} onClick={close}><X size={15} aria-hidden="true" /></Button>}
  </div>
}

export function Loading() {
  const { t } = usePreferences()
  return <p className="loading" role="status"><LoaderCircle aria-hidden="true" size={17} /> {t('loading')}</p>
}

export function Empty({ icon, title, children }: { icon: ReactNode; title: string; children?: ReactNode }) {
  return <div className="empty">
    <span className="empty-mark" aria-hidden="true">{icon}</span>
    <h2>{title}</h2>
    {children}
  </div>
}

const avatarColors = ['#dce7ff', '#bfc8ff', '#ddd6fe', '#a8e6df', '#5146a1']

export function Avatar({ username, small = false }: { username: string; small?: boolean }) {
  return <BoringAvatar
    name={username}
    variant="beam"
    colors={avatarColors}
    className={`avatar${small ? ' avatar-small' : ''}`}
    aria-hidden="true"
    focusable="false"
  />
}

export function VisibilityLabel({ visibility, archived }: { visibility: Visibility; archived?: boolean }) {
  const { t } = usePreferences()
  const Icon = visibility === 'public' ? Globe2 : visibility === 'private' ? Lock : EyeOff
  return <>
    <span className="visibility"><Icon size={14} aria-hidden="true" />{t(visibility)}</span>
    {archived && <span className="visibility archive-label"><Archive size={14} aria-hidden="true" />{t('archived')}</span>}
  </>
}

const deviceAppearance = matchMedia('(prefers-color-scheme: dark)')

function subscribeToAppearance(update: () => void) {
  deviceAppearance.addEventListener('change', update)
  return () => deviceAppearance.removeEventListener('change', update)
}

function systemIsDark() { return deviceAppearance.matches }

export function ThemeButton() {
  const { t, prefs, update } = usePreferences()
  const prefersDark = useSyncExternalStore(subscribeToAppearance, systemIsDark)
  const themeIsDark = prefs.theme === 'dark' || (prefs.theme === 'system' && prefersDark)
  const Icon = themeIsDark ? Sun : Moon
  const label = t(themeIsDark ? 'light' : 'dark')
  return <Button variant="ghost" shape="square" className="icon-button theme-toggle" type="button" aria-label={`${t('display')}: ${label}`} title={label} onClick={() => {
    const targetDark = !themeIsDark
    update({ theme: prefersDark === targetDark ? 'system' : targetDark ? 'dark' : 'light' })
  }}>
    <Icon size={18} aria-hidden="true" />
  </Button>
}

export type ConfirmAction = { title: string; body: string; label: string; destroy?: boolean; action: () => Promise<void> }

export function ConfirmDialog({ confirm, dismiss, restoreFocus }: { confirm: ConfirmAction | null; dismiss: () => void; restoreFocus?: () => void }) {
  const { t } = usePreferences()
  const [lastConfirm, setLastConfirm] = useState(confirm)
  const [error, setError] = useState<unknown>()
  const [busy, setBusy] = useState(false)
  const content = confirm ?? lastConfirm

  useEffect(() => {
    if (confirm) setLastConfirm(confirm)
  }, [confirm])

  function close() {
    setError(undefined)
    dismiss()
  }

  async function accept() {
    if (!confirm || busy) return
    setBusy(true)
    setError(undefined)
    try {
      await confirm.action()
      close()
    } catch (failure) {
      setError(failure)
    } finally {
      setBusy(false)
    }
  }

  return <Dialog.Root role="alertdialog" open={confirm !== null} onOpenChange={(open, event) => {
    if (busy) event.cancel()
    else if (!open) close()
  }} onOpenChangeComplete={open => { if (!open) restoreFocus?.() }}>
    <Dialog className="confirm">
      <Dialog.Title>{content?.title}</Dialog.Title>
      <Dialog.Description>{content?.body}</Dialog.Description>
      {error != null && <ErrorNote error={error} />}
      <div className="form-actions">
        <Dialog.Close render={(props) => <Button {...props} className="button" disabled={busy}>{t('cancel')}</Button>} />
        <Button className="button" variant={content?.destroy ? 'destructive' : 'primary'} onClick={() => void accept()} disabled={busy}>{content?.label}</Button>
      </div>
    </Dialog>
  </Dialog.Root>
}

export async function copyText(value: string) {
  if (navigator.clipboard && window.isSecureContext) {
    await navigator.clipboard.writeText(value)
    return
  }
  const previous = document.activeElement
  const textarea = document.createElement('textarea')
  textarea.value = value
  textarea.style.position = 'fixed'
  textarea.style.left = '-9999px'
  const modal = document.querySelector('dialog[open], [aria-modal="true"][data-open]')
  ;(modal ?? document.body).append(textarea)
  try {
    textarea.select()
    if (!document.execCommand('copy')) throw new Error('Clipboard is unavailable')
  } finally {
    textarea.remove()
    if (previous instanceof HTMLElement) previous.focus()
  }
}

export async function downloadFile(url: string, filename: string) {
  const response = await fetch(url, { credentials: 'same-origin' })
  if (!response.ok) throw new ApiError(response.status)
  const link = document.createElement('a')
  const blob = URL.createObjectURL(await response.blob())
  link.href = blob
  link.download = filename
  link.hidden = true
  document.body.append(link)
  link.click()
  link.remove()
  // The download adapter may read the object URL asynchronously.
  window.setTimeout(() => URL.revokeObjectURL(blob), 60_000)
}
