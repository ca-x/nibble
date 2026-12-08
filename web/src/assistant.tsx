import { useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { useNavigate } from 'react-router-dom'
import { MessageCircle, Plus, Search, Send, Settings2, Sparkles, X, Zap } from 'lucide-react'
import { usePreferences } from './preferences'
import './assistant.css'

const tabs = [
  { name: 'assistantChat', icon: MessageCircle },
  { name: 'assistantFind', icon: Search },
  { name: 'assistantActions', icon: Zap },
] as const

type Tab = typeof tabs[number]['name']
type Line = { role: 'user' | 'assistant'; text: string }

export function Assistant() {
  const { t } = usePreferences()
  const go = useNavigate()
  const [open, setOpen] = useState(false)
  const [tab, setTab] = useState<Tab>('assistantChat')
  const [draft, setDraft] = useState('')
  const [lines, setLines] = useState<Line[]>([])
  const [thinking, setThinking] = useState(false)
  const input = useRef<HTMLInputElement>(null)
  const orb = useRef<HTMLButtonElement>(null)
  const reply = useRef<number | undefined>(undefined)
  const index = tabs.findIndex(entry => entry.name === tab)

  useEffect(() => () => window.clearTimeout(reply.current), [])

  useEffect(() => {
    if (!open) return
    input.current?.focus()
    const onKey = (event: KeyboardEvent) => { if (event.key === 'Escape') { setOpen(false); orb.current?.focus() } }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, tab])

  function submit(event: FormEvent) {
    event.preventDefault()
    const text = draft.trim()
    if (!text) return
    setDraft('')
    if (tab === 'assistantFind') { setOpen(false); go(`/library/mine?q=${encodeURIComponent(text)}`); return }
    setLines(current => [...current, { role: 'user', text }])
    setThinking(true)
    window.clearTimeout(reply.current)
    reply.current = window.setTimeout(() => {
      setThinking(false)
      setLines(current => [...current, { role: 'assistant', text: t('assistantPending') }])
    }, 700)
  }

  function action(path: string) { setOpen(false); go(path) }

  return <div className={`assistant${open ? ' open' : ''}`}>
    <section className="assistant-panel" role="dialog" aria-label={t('assistant')} aria-hidden={!open} inert={!open}>
      <header className="assistant-head">
        <span className="assistant-glow small" aria-hidden="true"><Sparkles size={14} /></span>
        <strong>{t('assistant')}</strong>
        <button type="button" className="assistant-close" aria-label={t('assistantClose')} onClick={() => setOpen(false)}><X size={17} /></button>
      </header>
      <nav className="detail-tabs assistant-tabs" aria-label={t('assistant')}>
        {tabs.map(({ name, icon: Icon }) => <button type="button" key={name} aria-current={tab === name ? 'page' : undefined} className={tab === name ? 'active' : ''} onClick={() => setTab(name)}><Icon size={16} aria-hidden="true" /><span>{t(name)}</span></button>)}
        <span className="assistant-tab-indicator" aria-hidden="true" style={{ transform: `translateX(${index * 100}%)` }} />
      </nav>
      <div className="assistant-body">
        <div className="assistant-pane" key={tab}>
          {tab === 'assistantChat' && <div className="assistant-log" aria-live="polite">
            {lines.length === 0 && !thinking ? <p className="assistant-greeting">{t('assistantGreeting')}</p>
              : lines.map((line, i) => <p key={i} className={`bubble ${line.role}`}>{line.text}</p>)}
            {thinking && <p className="bubble assistant typing" aria-label="…"><span /><span /><span /></p>}
          </div>}
          {tab === 'assistantFind' && <p className="assistant-greeting">{t('assistantFindHint')}</p>}
          {tab === 'assistantActions' && <div className="assistant-actions">
            <button type="button" onClick={() => action('/new')}><Plus size={18} aria-hidden="true" />{t('assistantNewSnippet')}</button>
            <button type="button" onClick={() => action('/settings')}><Settings2 size={18} aria-hidden="true" />{t('assistantSettings')}</button>
          </div>}
        </div>
      </div>
      {tab !== 'assistantActions' && <form className="assistant-input" onSubmit={submit}>
        <input ref={input} value={draft} onChange={event => setDraft(event.target.value)} placeholder={t('assistantAsk')} aria-label={t('assistantAsk')} />
        <button type="submit" aria-label={t('assistantSend')} disabled={!draft.trim()}><Send size={16} /></button>
      </form>}
    </section>
    <button ref={orb} type="button" className="assistant-orb" aria-expanded={open} aria-label={open ? t('assistantClose') : t('assistantOpen')} onClick={() => setOpen(value => !value)}>
      <span className="orb-icon orb-spark" aria-hidden="true"><Sparkles size={22} /></span>
      <span className="orb-icon orb-close" aria-hidden="true"><X size={22} /></span>
    </button>
  </div>
}
