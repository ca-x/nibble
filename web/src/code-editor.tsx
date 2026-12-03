import { defaultKeymap, history, historyKeymap, indentMore } from '@codemirror/commands'
import { bracketMatching, defaultHighlightStyle, foldGutter, foldKeymap, HighlightStyle, indentOnInput, indentUnit, LanguageDescription, syntaxHighlighting } from '@codemirror/language'
import type { LanguageSupport } from '@codemirror/language'
import { languages } from '@codemirror/language-data'
import { Annotation, Compartment, EditorState, Transaction } from '@codemirror/state'
import { oneDark } from '@codemirror/theme-one-dark'
import { EditorView, keymap, lineNumbers } from '@codemirror/view'
import { useEffect, useEffectEvent, useLayoutEffect, useMemo, useRef } from 'react'
import { usePreferences } from './preferences'
import './code-editor.css'

type CodeEditorProps = {
  value: string
  filename: string
  tabs: boolean
  tabSize: number
  wrap: boolean
  showLineNumbers: boolean
  label: string
  scrollLabel: string
  helpId: string
  onChange: (value: string) => void
}

const settings = new Compartment()
const syntax = new Compartment()
const externalChange = Annotation.define<boolean>()
const folding = foldGutter()
let markdownSupport: Promise<LanguageSupport> | undefined

const highlighting = HighlightStyle.define(defaultHighlightStyle.specs.map(spec => {
  if (typeof spec.color !== 'string') return spec
  const light = `color-mix(in oklch, ${spec.color} 75%, var(--ink))`
  const dark = `color-mix(in oklch, ${spec.color} 30%, var(--ink))`
  return { ...spec, color: `light-dark(${light}, ${dark})` }
}))

const editorExtensions = [
  history(),
  indentOnInput(),
  bracketMatching(),
  keymap.of([
    {
      key: 'Tab',
      run(view) {
        const { state } = view
        if (!state.selection.main.empty) return indentMore(view)
        view.dispatch(state.replaceSelection(state.facet(indentUnit)), { scrollIntoView: true, userEvent: 'input' })
        return true
      },
    },
    {
      key: 'Escape',
      run(view) {
        view.setTabFocusMode(true)
        return true
      },
    },
    ...defaultKeymap,
    ...historyKeymap,
    ...foldKeymap,
  ]),
  EditorView.domEventHandlers({
    focus(_event, view) {
      view.setTabFocusMode(false)
    },
    // File drops bubble to EditForm so its UTF-8, binary and size checks still apply.
    drop(event) {
      return Boolean(event.dataTransfer?.files.length)
    },
  }),
]

export default function CodeEditor({ value, filename, tabs, tabSize, wrap, showLineNumbers, label, scrollLabel, helpId, onChange }: CodeEditorProps) {
  const { prefs, t } = usePreferences()
  const codeTheme = prefs.codeTheme
  const foldLine = t('foldLine')
  const unfoldLine = t('unfoldLine')
  const foldedCode = t('foldedCode')
  const unfoldCode = t('unfoldCode')
  const host = useRef<HTMLDivElement>(null)
  const editor = useRef<EditorView>(null)
  const reportChange = useEffectEvent(onChange)
  const language = useMemo(() => {
    const basename = filename.trim().split('/').at(-1) ?? ''
    const lower = basename.toLowerCase()
    return LanguageDescription.matchFilename(languages, basename)
      ?? LanguageDescription.matchFilename(languages, lower)
      ?? (lower.endsWith('.zsh') ? LanguageDescription.matchLanguageName(languages, 'zsh', false) : null)
  }, [filename])

  useLayoutEffect(() => {
    if (!host.current) return
    const view = new EditorView({
      parent: host.current,
      extensions: [
        editorExtensions,
        settings.of([]),
        syntax.of([]),
        EditorView.updateListener.of(update => {
          if (update.docChanged && !update.transactions.some(transaction => transaction.annotation(externalChange))) {
            reportChange(update.state.sliceDoc())
          }
        }),
      ],
    })
    editor.current = view
    return () => {
      editor.current = null
      view.destroy()
    }
  }, [])

  useLayoutEffect(() => {
    const view = editor.current
    if (!view) return
    const text = view.state.toText(value)
    if (!view.state.doc.eq(text)) {
      view.dispatch({
        changes: { from: 0, to: view.state.doc.length, insert: text },
        annotations: [externalChange.of(true), Transaction.addToHistory.of(false)],
      })
    }
  }, [value])

  useLayoutEffect(() => {
    const view = editor.current
    if (!view) return
    view.scrollDOM.tabIndex = 0
    view.scrollDOM.setAttribute('role', 'region')
    view.scrollDOM.setAttribute('aria-label', scrollLabel)
    view.dispatch({ effects: settings.reconfigure([
      indentUnit.of(tabs ? '\t' : ' '.repeat(tabSize)),
      EditorState.tabSize.of(tabSize),
      wrap ? EditorView.lineWrapping : [],
      showLineNumbers ? lineNumbers() : [],
      EditorState.phrases.of({ 'Fold line': foldLine, 'Unfold line': unfoldLine, 'folded code': foldedCode, unfold: unfoldCode }),
      folding,
      codeTheme === 'one-dark' ? oneDark : syntaxHighlighting(codeTheme === 'light' ? defaultHighlightStyle : highlighting),
      EditorView.contentAttributes.of({
        'aria-label': label,
        'aria-describedby': helpId,
        autocapitalize: 'off',
        autocorrect: 'off',
        spellcheck: 'false',
      }),
    ]) })
  }, [tabs, tabSize, wrap, showLineNumbers, label, scrollLabel, helpId, codeTheme, foldLine, unfoldLine, foldedCode, unfoldCode])

  useEffect(() => {
    const view = editor.current
    if (!view) return
    const markdown = language?.name === 'Markdown'
    view.dispatch({ effects: syntax.reconfigure(markdown ? [] : language?.support ?? []) })
    if (!language || (!markdown && language.support)) return

    let active = true
    if (markdown) markdownSupport ??= import('@codemirror/lang-markdown').then(module => module.markdown({ codeLanguages: languages }))
    const loaded = markdown ? markdownSupport : language.load()
    void loaded?.then(support => {
      if (active) view.dispatch({ effects: syntax.reconfigure(support) })
    }, () => { /* The text editor stays available if a language module fails to load. */ })
    return () => { active = false }
  }, [language])

  return <div className="snippet-code-editor" ref={host} />
}
