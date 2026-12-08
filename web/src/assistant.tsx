import { useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { useNavigate } from 'react-router-dom'
import { MessageCircle, Plus, Search, Send, Settings2, Sparkles, X, Zap } from 'lucide-react'
import { api } from './api'
import MarkdownPreview from './markdown'
import { usePreferences } from './preferences'
import { errorMessage } from './ui'
import './assistant.css'

const tabs = [
  { name: 'assistantChat', icon: MessageCircle },
  { name: 'assistantFind', icon: Search },
  { name: 'assistantActions', icon: Zap },
] as const

type Tab = typeof tabs[number]['name']
type Line = { role: 'user' | 'assistant'; text: string }
const MAX_TURNS = 20

export function Assistant() {
  const { t, lang } = usePreferences()
  const go = useNavigate()
  const [open, setOpen] = useState(false)
  const [tab, setTab] = useState<Tab>('assistantChat')
  const [draft, setDraft] = useState('')
  const [lines, setLines] = useState<Line[]>([])
  const [thinking, setThinking] = useState(false)
  const [failure, setFailure] = useState<unknown>()
  const input = useRef<HTMLInputElement>(null)
  const orb = useRef<HTMLButtonElement>(null)
  const index = tabs.findIndex(entry => entry.name === tab)

  useEffect(() => {
    if (!open) return
    input.current?.focus()
    const onKey = (event: KeyboardEvent) => { if (event.key === 'Escape') { setOpen(false); orb.current?.focus() } }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, tab])

  async function send(text: string) {
    const history = [...lines, { role: 'user' as const, text }].slice(-MAX_TURNS)
    setLines(history)
    setThinking(true)
    setFailure(undefined)
    try {
      const { text: answer } = await api<{ text: string }>('/assistant/chat', {
        method: 'POST',
        body: { messages: history.map(line => ({ role: line.role, content: line.text })) },
      })
      setLines(current => [...current, { role: 'assistant', text: answer }])
    } catch (error) {
      setFailure(error)
    } finally {
      setThinking(false)
    }
  }

  async function submit(event: FormEvent) {
    event.preventDefault()
    const text = draft.trim()
    if (!text || thinking) return
    setDraft('')
    if (tab === 'assistantFind') { setOpen(false); go(`/library/mine?q=${encodeURIComponent(text)}`); return }
    await send(text)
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
              : lines.map((line, i) => line.role === 'assistant'
                ? <div key={i} className="bubble assistant"><MarkdownPreview content={line.text} /></div>
                : <p key={i} className="bubble user">{line.text}</p>)}
            {thinking && <p className="bubble assistant typing" aria-label={t('assistantThinking')}><span /><span /><span /></p>}
            {failure != null && <p className="bubble assistant" role="alert">{errorMessage(failure, t, lang)}</p>}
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
        <button type="submit" aria-label={t('assistantSend')} disabled={!draft.trim() || thinking}><Send size={16} /></button>
      </form>}
    </section>
    <button ref={orb} type="button" className="assistant-orb" aria-expanded={open} aria-label={open ? t('assistantClose') : t('assistantOpen')} onClick={() => setOpen(value => !value)}>
      <span className="orb-icon orb-spark" aria-hidden="true"><Sparkles size={22} /></span>
      <span className="orb-icon orb-close" aria-hidden="true"><X size={22} /></span>
    </button>
  </div>
}
