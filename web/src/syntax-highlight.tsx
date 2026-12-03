import { useEffect, useMemo, useState } from 'react'
import { createHighlighterCore, createJavaScriptRegexEngine, useShikiHighlighter } from 'react-shiki/core'
import type { ShikiTransformer } from 'shiki/types'
import { grammars } from './code-block'
import type { CodeLanguage, HighlightProps } from './code-block'
import { usePreferences } from './preferences'
import type { CodeTheme } from './preferences'
import './syntax-highlight.css'

const themes = { light: 'github-light-high-contrast', dark: 'github-dark-high-contrast' } as const
const oneDark = 'one-dark-pro'
const codeThemes = {
  auto: themes,
  light: { light: themes.light, dark: themes.light },
  'one-dark': { light: oneDark, dark: oneDark },
} as const
// These theme tokens normally sit on inverted backgrounds that we omit on our code surfaces.
const colorReplacements = {
  [themes.light]: { '#ffffff': '#a0111f', '#e7ecf0': '#023b95' },
  [themes.dark]: { '#272b33': '#91cbff' },
}
type Highlighter = Awaited<ReturnType<typeof createHighlighterCore>>
let sharedHighlighter: Promise<Highlighter> | undefined
let pendingOneDark: Promise<void> | undefined
const pendingGrammars = new Map<CodeLanguage, Promise<Highlighter>>()

function loadGrammar(language: CodeLanguage) {
  const pending = pendingGrammars.get(language)
  if (pending) return pending
  sharedHighlighter ??= createHighlighterCore({
    themes: [import('shiki/themes/github-light-high-contrast.mjs'), import('shiki/themes/github-dark-high-contrast.mjs')],
    langs: [],
    engine: createJavaScriptRegexEngine(),
  })
  const loaded = sharedHighlighter.then(async highlighter => {
    await highlighter.loadLanguage(grammars[language])
    return highlighter
  })
  pendingGrammars.set(language, loaded)
  return loaded
}

export default function SyntaxHighlight(props: HighlightProps) {
  const { prefs: { codeTheme } } = usePreferences()
  const [ready, setReady] = useState<{ highlighter: Highlighter; codeTheme: CodeTheme }>()
  useEffect(() => {
    let active = true
    void loadGrammar(props.language).then(async highlighter => {
      if (codeTheme === 'one-dark') {
        pendingOneDark ??= highlighter.loadTheme(import('shiki/themes/one-dark-pro.mjs'))
        await pendingOneDark
      }
      if (active) setReady({ highlighter, codeTheme })
    }).catch(() => {
      // The source is still readable if a grammar or theme fails to load.
    })
    return () => { active = false }
  }, [props.language, codeTheme])
  return ready?.codeTheme === codeTheme ? <HighlightedCode {...props} {...ready} /> : props.fallback
}

function HighlightedCode({ code, language, className, scrollLabel, targetLine, fallback, highlighter, codeTheme }: HighlightProps & { highlighter: Highlighter; codeTheme: CodeTheme }) {
  const transformers = useMemo<ShikiTransformer[]>(() => [{
    pre(node) {
      if (className) this.addClassToHast(node, className)
      if (scrollLabel) {
        node.properties.role = 'region'
        node.properties.ariaLabel = scrollLabel
      }
    },
    line(node, line) {
      if (line === targetLine) this.addClassToHast(node, 'search-target-line')
    },
  }], [className, scrollLabel, targetLine])
  const highlighted = useShikiHighlighter(code, language, codeThemes[codeTheme], {
    highlighter,
    defaultColor: false,
    rootStyle: false,
    colorReplacements,
    tabindex: scrollLabel ? 0 : false,
    tokenizeMaxLineLength: 4_000,
    tokenizeTimeLimit: 100,
    transformers,
  })
  return highlighted ?? fallback
}
