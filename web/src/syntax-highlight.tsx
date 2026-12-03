import { useEffect, useMemo, useState } from 'react'
import { createHighlighterCore, createJavaScriptRegexEngine, useShikiHighlighter } from 'react-shiki/core'
import type { ShikiTransformer } from 'shiki/types'
import { grammars } from './code-block'
import type { CodeLanguage, HighlightProps } from './code-block'
import './syntax-highlight.css'

const themes = { light: 'github-light-high-contrast', dark: 'github-dark-high-contrast' } as const
// These theme tokens normally sit on inverted backgrounds that we omit on our code surfaces.
const colorReplacements = {
  [themes.light]: { '#ffffff': '#a0111f', '#e7ecf0': '#023b95' },
  [themes.dark]: { '#272b33': '#91cbff' },
}
type Highlighter = Awaited<ReturnType<typeof createHighlighterCore>>
let sharedHighlighter: Promise<Highlighter> | undefined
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
  const [highlighter, setHighlighter] = useState<Highlighter>()
  useEffect(() => {
    let active = true
    void loadGrammar(props.language).then(instance => {
      if (active) setHighlighter(instance)
    }).catch(() => {
      // The source is still readable if a grammar or theme fails to load.
    })
    return () => { active = false }
  }, [props.language])
  return highlighter ? <HighlightedCode {...props} highlighter={highlighter} /> : props.fallback
}

function HighlightedCode({ code, language, className, scrollLabel, targetLine, fallback, highlighter }: HighlightProps & { highlighter: Highlighter }) {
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
  const highlighted = useShikiHighlighter(code, language, themes, {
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
