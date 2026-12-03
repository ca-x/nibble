import { lazy, Suspense } from 'react'
import type { ReactElement } from 'react'

// Import individual grammars so an unused language never loads with the file view.
export const grammars = {
  css: () => import('shiki/langs/css.mjs'),
  diff: () => import('shiki/langs/diff.mjs'),
  dockerfile: () => import('shiki/langs/dockerfile.mjs'),
  go: () => import('shiki/langs/go.mjs'),
  html: () => import('shiki/langs/html.mjs'),
  javascript: () => import('shiki/langs/javascript.mjs'),
  json: () => import('shiki/langs/json.mjs'),
  jsx: () => import('shiki/langs/jsx.mjs'),
  markdown: () => import('shiki/langs/markdown.mjs'),
  python: () => import('shiki/langs/python.mjs'),
  rust: () => import('shiki/langs/rust.mjs'),
  shellscript: () => import('shiki/langs/shellscript.mjs'),
  sql: () => import('shiki/langs/sql.mjs'),
  toml: () => import('shiki/langs/toml.mjs'),
  tsx: () => import('shiki/langs/tsx.mjs'),
  typescript: () => import('shiki/langs/typescript.mjs'),
  xml: () => import('shiki/langs/xml.mjs'),
  yaml: () => import('shiki/langs/yaml.mjs'),
}

export type CodeLanguage = keyof typeof grammars
export type HighlightProps = { code: string; language: CodeLanguage; className?: string; scrollLabel?: string; targetLine?: number; fallback: ReactElement }

const aliases = new Map<string, CodeLanguage>([
  ['bash', 'shellscript'], ['sh', 'shellscript'], ['shell', 'shellscript'], ['zsh', 'shellscript'],
  ['js', 'javascript'], ['ts', 'typescript'], ['md', 'markdown'], ['py', 'python'], ['rs', 'rust'],
  ['yml', 'yaml'],
])

const maxHighlightedCharacters = 100_000
const maxHighlightedLines = 3_000
const Highlight = lazy(() => import('./syntax-highlight').catch(() => ({
  default: ({ fallback }: HighlightProps) => fallback,
})))

function supportedLanguage(hint: string | undefined): CodeLanguage | undefined {
  const candidate = hint?.toLowerCase() ?? ''
  if (Object.hasOwn(grammars, candidate)) return candidate as CodeLanguage
  return aliases.get(candidate)
}

export function CodeBlock({ code, language, className, scrollLabel, targetLine }: { code: string; language?: string; className?: string; scrollLabel?: string; targetLine?: number }) {
  const access = scrollLabel ? { role: 'region', tabIndex: 0, 'aria-label': scrollLabel } : {}
  const lines = targetLine ? code.split('\n') : undefined
  const source = targetLine && lines && targetLine <= lines.length ? <>
    {targetLine > 1 && lines.slice(0, targetLine - 1).join('\n') + '\n'}
    <span className="search-target-line">{lines[targetLine - 1]}</span>
    {targetLine < lines.length && '\n' + lines.slice(targetLine).join('\n')}
  </> : code
  const fallback = <pre className={className} {...access}><code>{source}</code></pre>
  const syntax = supportedLanguage(language)
  if (!syntax || !code || code.length > maxHighlightedCharacters || code.split('\n', maxHighlightedLines + 1).length > maxHighlightedLines) {
    return fallback
  }
  return <Suspense fallback={fallback}>
    <Highlight key={`${syntax}\0${code}`} code={code} language={syntax} className={className} scrollLabel={scrollLabel} targetLine={targetLine} fallback={fallback} />
  </Suspense>
}
