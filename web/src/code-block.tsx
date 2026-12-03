import { lazy, Suspense } from 'react'
import type { ReactElement } from 'react'
import { GpuHighlight } from './gpu-highlight'

// Import individual grammars so an unused language never loads with the file view.
export const grammars = {
  c: () => import('shiki/langs/c.mjs'),
  cpp: () => import('shiki/langs/cpp.mjs'),
  csharp: () => import('shiki/langs/csharp.mjs'),
  css: () => import('shiki/langs/css.mjs'),
  diff: () => import('shiki/langs/diff.mjs'),
  dockerfile: () => import('shiki/langs/dockerfile.mjs'),
  fish: () => import('shiki/langs/fish.mjs'),
  go: () => import('shiki/langs/go.mjs'),
  html: () => import('shiki/langs/html.mjs'),
  java: () => import('shiki/langs/java.mjs'),
  javascript: () => import('shiki/langs/javascript.mjs'),
  json: () => import('shiki/langs/json.mjs'),
  jsx: () => import('shiki/langs/jsx.mjs'),
  kotlin: () => import('shiki/langs/kotlin.mjs'),
  lua: () => import('shiki/langs/lua.mjs'),
  markdown: () => import('shiki/langs/markdown.mjs'),
  php: () => import('shiki/langs/php.mjs'),
  powershell: () => import('shiki/langs/powershell.mjs'),
  python: () => import('shiki/langs/python.mjs'),
  ruby: () => import('shiki/langs/ruby.mjs'),
  rust: () => import('shiki/langs/rust.mjs'),
  shellscript: () => import('shiki/langs/shellscript.mjs'),
  sql: () => import('shiki/langs/sql.mjs'),
  swift: () => import('shiki/langs/swift.mjs'),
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
  ['yml', 'yaml'], ['c++', 'cpp'], ['c#', 'csharp'], ['cs', 'csharp'], ['kt', 'kotlin'],
  ['ps1', 'powershell'], ['rb', 'ruby'],
])

const maxHighlightedCharacters = 100_000
const maxHighlightedLines = 3_000
const Highlight = lazy(() => import('./syntax-highlight').catch(() => ({
  default: ({ fallback }: HighlightProps) => fallback,
})))

function supportedLanguage(hint: string): CodeLanguage | undefined {
  if (Object.hasOwn(grammars, hint)) return hint as CodeLanguage
  return aliases.get(hint)
}

export function CodeBlock({ code, language, className, scrollLabel, targetLine, gpu }: {
  code: string
  language?: string
  className?: string
  scrollLabel?: string
  targetLine?: number
  gpu?: boolean
}) {
  const access = scrollLabel ? { role: 'region', tabIndex: 0, 'aria-label': scrollLabel } : {}
  const lines = targetLine ? code.split('\n') : undefined
  const source = targetLine && lines && targetLine <= lines.length ? <>
    {targetLine > 1 && lines.slice(0, targetLine - 1).join('\n') + '\n'}
    <span className="search-target-line">{lines[targetLine - 1]}</span>
    {targetLine < lines.length && '\n' + lines.slice(targetLine).join('\n')}
  </> : code
  const fallback = <pre className={className} {...access}><code>{source}</code></pre>
  const hint = language?.trim().toLowerCase() ?? ''
  const syntax = supportedLanguage(hint)
  if (!syntax || !code || code.length > maxHighlightedCharacters || code.split('\n', maxHighlightedLines + 1).length > maxHighlightedLines) {
    return fallback
  }
  const shiki = <Suspense fallback={fallback}>
    <Highlight key={`${syntax}\0${code}`} code={code} language={syntax} className={className} scrollLabel={scrollLabel} targetLine={targetLine} fallback={fallback} />
  </Suspense>
  return gpu && !targetLine && syntax !== 'diff' ? <GpuHighlight code={code} source={fallback} fallback={shiki} /> : shiki
}
