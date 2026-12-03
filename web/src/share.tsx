import { Button } from '@cloudflare/kumo/components/button'
import { Input } from '@cloudflare/kumo/components/input'
import { FileCode2, LockKeyhole } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { usePreferences } from './preferences'
import { shareAddress } from './share-link'
import { Loading } from './ui'
import './share.css'

type Snapshot = {
  title: string
  description: string
  revision: string
  files: Record<string, string>
  binary_files: string[]
  expires_at: string | null
}
type OpenResult = { kind: 'open'; snapshot: Snapshot }
  | { kind: 'challenge' | 'incorrect' | 'unavailable' | 'error' }
  | { kind: 'limited'; seconds: number }

export function shareRequest({ pathname, hash }: Location) {
  const address = shareAddress(pathname, hash)
  async function open(credential?: string): Promise<OpenResult> {
    if (!address) return { kind: 'unavailable' }
    try {
      const response = await fetch(`/api/web-shares/${address.id}/open`, {
        method: 'POST',
        headers: { Accept: 'application/json', 'Content-Type': 'application/json' },
        credentials: 'same-origin',
        cache: 'no-store',
        referrerPolicy: 'no-referrer',
        redirect: 'error',
        body: JSON.stringify({ token: address.token, 'password': credential }),
      })
      switch (response.status) {
        case 200: return { kind: 'open', snapshot: await response.json() as Snapshot }
        case 401: return { kind: 'challenge' }
        case 403: return { kind: 'incorrect' }
        case 404: return { kind: 'unavailable' }
        case 429: {
          const seconds = Number(response.headers.get('Retry-After'))
          return { kind: 'limited', seconds: Number.isSafeInteger(seconds) && seconds > 0 ? seconds : 1 }
        }
        default: return { kind: 'error' }
      }
    } catch {
      return { kind: 'error' }
    }
  }

  return { open, initial: open() }
}

export function SharePage({ request }: { request: ReturnType<typeof shareRequest> }) {
  const { t, time } = usePreferences()
  const [result, setResult] = useState<OpenResult>()
  const [challenged, setChallenged] = useState(false)
  const [busy, setBusy] = useState(false)
  const [wait, setWait] = useState(false)
  const [tooLong, setTooLong] = useState(false)
  const heading = useRef<HTMLHeadingElement>(null)
  const submitted = useRef(false)
  const isChallenge = result?.kind === 'challenge' || result?.kind === 'incorrect'
  const needsCredential = isChallenge || (challenged && (result?.kind === 'limited' || result?.kind === 'error'))

  useEffect(() => {
    let active = true
    void request.initial.then(next => { if (active) setResult(next) })
    const reload = () => window.location.reload()
    window.addEventListener('hashchange', reload)
    return () => {
      active = false
      window.removeEventListener('hashchange', reload)
    }
  }, [request])

  useEffect(() => {
    if (result?.kind !== 'limited') return
    setWait(true)
    const timer = window.setTimeout(() => setWait(false), Math.min(result.seconds * 1000, 2_147_483_647))
    return () => clearTimeout(timer)
  }, [result])

  useEffect(() => {
    if (submitted.current && (result?.kind === 'open' || result?.kind === 'unavailable')) heading.current?.focus()
  }, [result])

  async function retry(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy || (result?.kind === 'limited' && wait)) return
    const form = event.currentTarget
    const value = new FormData(form).get('credential')
    const credential = typeof value === 'string' ? value : undefined
    if (credential && new TextEncoder().encode(credential).length > 1024) {
      setTooLong(true)
      return
    }
    submitted.current = true
    if (needsCredential) setChallenged(true)
    setTooLong(false)
    setBusy(true)
    const next = await request.open(credential)
    form.reset()
    setResult(next)
    setBusy(false)
  }

  const snapshot = result?.kind === 'open' ? result.snapshot : undefined
  const message = result?.kind === 'unavailable' ? 'shareUnavailable'
    : tooLong ? 'sharePasswordLength' : result?.kind === 'incorrect' ? 'shareIncorrect'
      : result?.kind === 'limited' ? 'shareRateLimited' : result?.kind === 'error' ? 'error' : undefined

  return <main className={`share-page${snapshot ? ' share-page-open' : ''}`}>
    <header className="share-page-heading">
      <span className="share-mark"><LockKeyhole size={22} aria-hidden="true" /></span>
      <div>
        {snapshot && <p>{t('sharedSnippet')}</p>}
        <h1 ref={heading} tabIndex={-1}>{snapshot?.title || t('sharedSnippet')}</h1>
      </div>
    </header>
    {!result && <Loading />}
    {message && <p className="share-feedback" role={result?.kind === 'unavailable' ? 'status' : 'alert'}>{t(message)}{result?.kind === 'limited' && wait && ` (${result.seconds} s)`}</p>}
    {(needsCredential || result?.kind === 'limited' || result?.kind === 'error') &&
      <form className="share-unlock" onSubmit={event => void retry(event)}>
        {needsCredential && <Input name="credential" type="password" autoComplete="off" label={t('sharePassword')}
          description={t('shareUnlockHelp')} required autoFocus onInput={() => setTooLong(false)} />}
        <Button variant="primary" className="button primary" type="submit" disabled={busy || (result?.kind === 'limited' && wait)}>
          {t(busy ? 'loading' : needsCredential ? 'shareUnlock' : 'retry')}
        </Button>
      </form>}
    {snapshot && <>
      {snapshot.description && <p className="share-description">{snapshot.description}</p>}
      <div className="share-revision"><span>{t('shareRevision')} <code title={snapshot.revision}>{snapshot.revision.slice(0, 12)}</code></span>
        {snapshot.expires_at && <span>{t('expires')} <time dateTime={snapshot.expires_at}>{time(snapshot.expires_at)}</time></span>}
      </div>
      {Object.entries(snapshot.files).map(([name, content]) => <article className="share-file" key={name}>
        <h2><FileCode2 size={16} aria-hidden="true" />{name}</h2>
        {content ? <pre tabIndex={0} aria-label={name}><code>{content}</code></pre> : <p>{t('emptyFile')}</p>}
      </article>)}
      {snapshot.binary_files.map(name => <article className="share-file" key={name}>
        <h2><FileCode2 size={16} aria-hidden="true" />{name}</h2>
        <p>{t('shareBinaryUnavailable')}</p>
      </article>)}
    </>}
  </main>
}
