import { Button, LinkButton } from '@cloudflare/kumo/components/button'
import { lazy, Suspense, useEffect, useMemo, useRef, useState } from 'react'
import { BookOpen, Braces, Copy, Download, File, FileCode2, FileText, Table2, Workflow } from 'lucide-react'
import { rawUrl } from './api'
import { CodeBlock, PlainLines } from './code-block'
import type { MarkdownTasks } from './markdown'
import Mermaid from './mermaid'
import { usePreferences } from './preferences'
import { PreviewSource } from './preview-support'
import { copyText, downloadFile, ErrorNote, Loading, Notice } from './ui'

const Markdown = lazy(() => import('./markdown'))
const Notebook = lazy(() => import('./notebook').catch(() => ({
  default: ({ content }: { content: string }) => <PreviewSource content={content} kind="notebook" />,
})))

const languageNames: Record<string, { name: string; syntax: string; color: string }> = {
  rs: { name: 'Rust', syntax: 'rust', color: 'rust' },
  go: { name: 'Go', syntax: 'go', color: 'go' },
  ts: { name: 'TypeScript', syntax: 'typescript', color: 'typescript' },
  js: { name: 'JavaScript', syntax: 'javascript', color: 'javascript' },
  c: { name: 'C', syntax: 'c', color: 'go' },
  cpp: { name: 'C++', syntax: 'cpp', color: 'go' },
  cs: { name: 'C#', syntax: 'csharp', color: 'config' },
  java: { name: 'Java', syntax: 'java', color: 'go' },
  kt: { name: 'Kotlin', syntax: 'kotlin', color: 'config' },
  lua: { name: 'Lua', syntax: 'lua', color: 'config' },
  php: { name: 'PHP', syntax: 'php', color: 'config' },
  ps1: { name: 'PowerShell', syntax: 'powershell', color: 'shell' },
  rb: { name: 'Ruby', syntax: 'ruby', color: 'rust' },
  swift: { name: 'Swift', syntax: 'swift', color: 'rust' },
  py: { name: 'Python', syntax: 'python', color: 'python' },
  sh: { name: 'Shell', syntax: 'shellscript', color: 'shell' },
  zsh: { name: 'Shell', syntax: 'shellscript', color: 'shell' },
  bash: { name: 'Shell', syntax: 'shellscript', color: 'shell' },
  fish: { name: 'Fish', syntax: 'fish', color: 'shell' },
  css: { name: 'CSS', syntax: 'css', color: 'css' },
  html: { name: 'HTML', syntax: 'html', color: 'markup' },
  xml: { name: 'XML', syntax: 'xml', color: 'markup' },
  json: { name: 'JSON', syntax: 'json', color: 'config' },
  md: { name: 'Markdown', syntax: 'markdown', color: 'markdown' },
  markdown: { name: 'Markdown', syntax: 'markdown', color: 'markdown' },
  yaml: { name: 'YAML', syntax: 'yaml', color: 'config' },
  yml: { name: 'YAML', syntax: 'yaml', color: 'config' },
  toml: { name: 'TOML', syntax: 'toml', color: 'config' },
  sql: { name: 'SQL', syntax: 'sql', color: 'config' },
  csv: { name: 'CSV', syntax: '', color: 'data' },
  tsv: { name: 'TSV', syntax: '', color: 'data' },
  ipynb: { name: 'Jupyter Notebook', syntax: 'json', color: 'data' },
  mmd: { name: 'Mermaid', syntax: '', color: 'markup' },
  dockerfile: { name: 'Dockerfile', syntax: 'dockerfile', color: 'go' },
  diff: { name: 'Diff', syntax: 'diff', color: 'data' },
}
languageNames.tsx = { ...languageNames.ts, syntax: 'tsx' }
languageNames.jsx = { ...languageNames.js, syntax: 'jsx' }
languageNames.mermaid = languageNames.mmd
languageNames.h = languageNames.c
languageNames.cc = languageNames.cxx = languageNames.hpp = languageNames.cpp
languageNames.kts = languageNames.kt
languageNames.psd1 = languageNames.psm1 = languageNames.ps1

export function filenameLanguage(filename: string | null | undefined) {
  const name = filename?.toLowerCase().split('/').at(-1)
  if (!name) return undefined
  return languageNames[name.split('.').at(-1) ?? '']
}

export function filePreviewKind(filename: string) {
  switch (filenameLanguage(filename.trim())?.name) {
    case 'Markdown': return 'markdown'
    case 'CSV': return 'csv'
    case 'TSV': return 'tsv'
    case 'Jupyter Notebook': return 'notebook'
    case 'Mermaid': return 'mermaid'
    default: return undefined
  }
}

function parseRows(source: string, separator: string) {
  const rows: string[][] = []
  let row: string[] = []
  let value = ''
  let open = false
  for (let position = 0; position < source.length; position += 1) {
    const char = source[position]
    if (char === '"' && (open || value === '')) {
      if (open && source[position + 1] === '"') {
        value += '"'
        position += 1
      } else open = !open
    } else if (!open && (char === separator || char === '\n' || char === '\r')) {
      row.push(value)
      value = ''
      if (char === separator) continue
      rows.push(row)
      if (rows.length >= 1000) break
      row = []
      if (char === '\r' && source[position + 1] === '\n') position += 1
    } else value += char
  }
  if ((row.length || value) && rows.length < 1000) rows.push([...row, value])
  return rows
}

function LineNumbers({ content, targetLine }: { content: string; targetLine?: number }) {
  const numbers = useMemo(() => {
    let text = '1'
    let line = 1
    for (let i = content.indexOf('\n'); i >= 0 && i < content.length - 1; i = content.indexOf('\n', i + 1)) {
      text += `\n${++line}`
    }
    return text
  }, [content])
  return <div className="line-numbers" aria-hidden="true"><PlainLines text={numbers} targetLine={targetLine} /></div>
}

export function FileCode({ content, filename, targetLine, plain }: { content: string; filename: string; targetLine?: number; plain?: boolean }) {
  const { prefs, t } = usePreferences()
  const scroll = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!targetLine || !scroll.current) return
    const line = scroll.current.querySelector('.search-target-line') ?? scroll.current
    line.scrollIntoView({ block: 'center', inline: 'nearest' })
    scroll.current.focus({ preventScroll: true })
  }, [targetLine])
  if (!content) return <p className="file-empty">{t('emptyFile')}</p>
  const syntax = plain ? undefined : filenameLanguage(filename)?.syntax
  return <div ref={scroll} className="code-scroll" role="group" tabIndex={0} aria-label={targetLine ? `${filename}:${targetLine}` : filename} style={{ tabSize: prefs.indent === '2' ? 2 : 4 }}>
    {(prefs.lineNumbers || targetLine) && <LineNumbers content={content} targetLine={targetLine} />}
    <CodeBlock className="code-content" code={content} language={syntax} targetLine={targetLine} gpu />
  </div>
}

export function FilePreview({ filename, content, tasks }: { filename: string; content: string; tasks?: MarkdownTasks }) {
  const kind = filePreviewKind(filename)
  const { t } = usePreferences()
  if (!content) return <p className="file-empty">{t('emptyFile')}</p>
  if (kind === 'markdown') return <Suspense fallback={<Loading />}><Markdown content={content} tasks={tasks} /></Suspense>
  if (kind === 'notebook') return <Suspense fallback={<Loading />}><Notebook content={content} /></Suspense>
  if (kind === 'mermaid') return <Mermaid content={content} />
  if (kind !== 'csv' && kind !== 'tsv') return <FileCode filename={filename} content={content} />
  const [header, ...rows] = parseRows(content, kind === 'csv' ? ',' : '\t')
  if (!header) return <p className="file-empty">{t('emptyFile')}</p>
  return <div className="table-scroll" role="group" tabIndex={0} aria-label={filename}>
    <table className="data-table">
      <thead><tr>{header.map((value, index) => <th key={index} scope="col">{value}</th>)}</tr></thead>
      <tbody>{rows.map((row, index) => <tr key={index}>{row.map((value, cell) => <td key={cell}>{value}</td>)}</tr>)}</tbody>
    </table>
  </div>
}

function useFileHeading(targeted: boolean) {
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    if (!targeted || !heading.current) return
    heading.current.scrollIntoView({ block: 'center', inline: 'nearest' })
    heading.current.focus({ preventScroll: true })
  }, [targeted])
  return heading
}

export function FilePanel({ id, filename, content, revision, embedded, tasks, target }: { id: string; filename: string; content: string; revision?: string; embedded?: boolean; tasks?: MarkdownTasks; target?: number | null }) {
  const { t } = usePreferences()
  const kind = filePreviewKind(filename)
  const previewByDefault = kind === 'notebook' || kind === 'mermaid'
  const [preview, setPreview] = useState(previewByDefault && typeof target !== 'number')
  const heading = useFileHeading(target === null)
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState<unknown>()
  const Icon = kind === 'csv' || kind === 'tsv' ? Table2 : kind === 'markdown' ? FileText : kind === 'notebook' ? BookOpen : kind === 'mermaid' ? Workflow : FileCode2

  async function copy() {
    setError(undefined)
    try {
      await copyText(content)
      setCopied(true)
    } catch (failure) {
      setError(failure)
    }
  }

  return <section className={previewByDefault ? 'file-panel file-panel-preview' : 'file-panel'} aria-label={filename}>
    <div className="file-bar">
      <h3 ref={heading} tabIndex={target === null ? -1 : undefined}><Icon size={17} aria-hidden="true" /><span>{filename}</span></h3>
      <div className="file-actions">
        {kind && <Button variant="ghost" size="sm" className="button subtle small" type="button" aria-pressed={preview} onClick={() => setPreview(value => !value)}><Braces size={15} aria-hidden="true" />{t(preview ? 'code' : 'preview')}</Button>}
        <LinkButton size="sm" className="button small" href={rawUrl(id, filename, revision)} external>{t('raw')}</LinkButton>
        {!embedded && <Button variant="ghost" shape="square" size="sm" className="icon-button small download-file" type="button" aria-label={t('downloadFile')} title={t('downloadFile')} onClick={() => {
          const url = rawUrl(id, filename, revision)
          void downloadFile(url, filename.split('/').at(-1) || filename).catch(setError)
        }}><Download size={15} aria-hidden="true" /></Button>}
        {!embedded && <Button variant="ghost" shape="square" size="sm" className="icon-button small" type="button" aria-label={t('copy')} title={t('copy')} onClick={() => void copy()}><Copy size={15} aria-hidden="true" /></Button>}
      </div>
    </div>
    {copied && <Notice close={() => setCopied(false)}>{t('copied')}</Notice>}
    {error != null && <ErrorNote error={error} />}
    {preview ? <FilePreview filename={filename} content={content} tasks={revision || embedded ? undefined : tasks} /> : <FileCode filename={filename} content={content} targetLine={target ?? undefined} />}
  </section>
}

export function BinaryPanel({ id, filename, revision, embedded, targeted = false }: { id: string; filename: string; revision?: string; embedded?: boolean; targeted?: boolean }) {
  const { t } = usePreferences()
  const heading = useFileHeading(targeted)
  const [error, setError] = useState<unknown>()
  const url = rawUrl(id, filename, revision)
  return <section className="file-panel" aria-label={filename}>
    <div className="file-bar">
      <h3 ref={heading} tabIndex={targeted ? -1 : undefined}><File size={17} aria-hidden="true" /><span>{filename}</span></h3>
      {embedded
        ? <LinkButton size="sm" className="button small" href={url} external>{t('downloadFile')}</LinkButton>
        : <Button size="sm" className="button small" type="button" onClick={() => void downloadFile(url, filename.split('/').at(-1) || filename).catch(setError)}><Download size={15} aria-hidden="true" />{t('downloadFile')}</Button>}
    </div>
    {error != null && <ErrorNote error={error} />}
    <p className="file-empty">{t('binaryFile')}</p>
  </section>
}
