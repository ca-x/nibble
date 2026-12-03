import { useMemo } from 'react'
import { CodeBlock } from './code-block'
import Markdown from './markdown'
import { usePreferences } from './preferences'
import { PreviewSource, usePreviewLabels } from './preview-support'

type Cell = {
  type: 'markdown' | 'code' | 'raw'
  source: string
  executionCount?: number
  outputs: unknown[]
}

function record(input: unknown): Record<string, unknown> | undefined {
  return input !== null && typeof input === 'object' && !Array.isArray(input)
    ? input as Record<string, unknown>
    : undefined
}

function text(input: unknown): string | undefined {
  if (typeof input === 'string') return input
  if (Array.isArray(input) && input.every(value => typeof value === 'string')) return input.join('')
  return undefined
}

function readNotebook(content: string): { cells: Cell[]; language: string } | undefined {
  if (content.length > 2 * 1024 * 1024) return
  let notebook: Record<string, unknown> | undefined
  try {
    notebook = record(JSON.parse(content))
  } catch {
    return
  }
  if (!notebook || !Array.isArray(notebook.cells) || notebook.cells.length > 400) return

  const cells: Cell[] = []
  let outputCount = 0
  for (const input of notebook.cells) {
    const cell = record(input)
    const type = cell?.cell_type
    const source = text(cell?.source)
    if (!cell || (type !== 'markdown' && type !== 'code' && type !== 'raw') || source === undefined) return
    const outputs: unknown[] = type === 'code' && Array.isArray(cell.outputs) ? cell.outputs : []
    outputCount += outputs.length
    if (outputCount > 1_000) return
    const count = cell.execution_count
    cells.push({ type, source, executionCount: typeof count === 'number' && Number.isSafeInteger(count) && count >= 0 ? count : undefined, outputs })
  }

  const metadata = record(notebook.metadata)
  const language = text(record(metadata?.language_info)?.name) || text(record(metadata?.kernelspec)?.language) || 'python'
  return { cells, language }
}

const rasterImages = [
  ['image/png', (header: string) => header.startsWith('\x89PNG\r\n\x1a\n')],
  ['image/jpeg', (header: string) => header.startsWith('\xff\xd8\xff')],
  ['image/gif', (header: string) => header.startsWith('GIF87a') || header.startsWith('GIF89a')],
  ['image/webp', (header: string) => header.startsWith('RIFF') && header.slice(8, 12) === 'WEBP'],
] as const

function rasterOutput(data: Record<string, unknown> | undefined) {
  for (const [mime, validHeader] of rasterImages) {
    const encoded = text(data?.[mime])?.replace(/\s/g, '')
    if (!encoded || encoded.length % 4 !== 0 || !/^[a-z0-9+/]+={0,2}$/i.test(encoded)) continue
    if (validHeader(atob(encoded.slice(0, 16)))) return `data:${mime};base64,${encoded}`
  }
  return undefined
}

function NotebookOutput({ input }: { input: unknown }) {
  const labels = usePreviewLabels()
  const output = record(input)
  let printed: string | undefined
  let image: string | undefined
  if (output?.output_type === 'stream') {
    printed = text(output.text)
  } else if (output?.output_type === 'error') {
    const summary = [text(output.ename), text(output.evalue)].filter(Boolean).join(': ')
    printed = summary || text(output.traceback)
  } else if (output?.output_type === 'display_data' || output?.output_type === 'execute_result') {
    const data = record(output.data)
    printed = text(data?.['text/plain'])
    image = rasterOutput(data)
  }

  if (printed === undefined && !image) return <p className="preview-note">{labels.outputUnavailable}</p>
  return <div className="notebook-output">
    {printed && <CodeBlock code={printed} scrollLabel={labels.savedOutput} />}
    {image && <img src={image} alt={labels.outputImage} loading="lazy" decoding="async" />}
  </div>
}

export default function NotebookPreview({ content }: { content: string }) {
  const { t } = usePreferences()
  const labels = usePreviewLabels()
  const notebook = useMemo(() => readNotebook(content), [content])
  if (!notebook) return <PreviewSource content={content} kind="notebook" />
  if (!notebook.cells.length) return <p className="preview-note">{labels.notebookEmpty}</p>

  return <ol className="notebook-preview" role="list" aria-label={labels.notebook}>
    {notebook.cells.map((cell, index) => <li className="notebook-cell" key={index}>
      {cell.type === 'markdown' ? <Markdown content={cell.source} /> : <>
        {cell.executionCount !== undefined && <div className="notebook-execution"><code>In [{cell.executionCount}]</code></div>}
        <CodeBlock code={cell.source} language={cell.type === 'code' ? notebook.language : undefined} scrollLabel={t('code')} />
      </>}
      {cell.outputs.length > 0 && <div className="notebook-outputs" role="group" aria-label={labels.savedOutput}>
        {cell.outputs.map((output, outputIndex) => <NotebookOutput key={outputIndex} input={output} />)}
      </div>}
    </li>)}
  </ol>
}
