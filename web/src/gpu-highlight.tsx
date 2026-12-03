import { cloneElement, useEffect, useRef, useState } from 'react'
import type { ComponentPropsWithRef, ReactElement } from 'react'
import './gpu-highlight.css'

type Spans = Awaited<ReturnType<typeof import('gpu-lexer').parse>>
const tokenTypes = new Set(['plain', 'comment', 'string', 'number', 'keyword', 'type', 'function', 'constant', 'operator'])
const inferenceTimeoutMs = 8_000
let worker: Worker | undefined
let gpuFailed = false
let queue = Promise.resolve<unknown>(undefined)

function validateSpans(code: string, spans: unknown): spans is Spans {
  if (!Array.isArray(spans) || spans.length > code.length) return false
  let end = 0
  let colored = false
  for (const span of spans) {
    if (!span || !tokenTypes.has(span.type) || span.start !== end || !Number.isInteger(span.end) || span.end <= end || span.end > code.length) return false
    end = span.end
    // Offsets are UTF-16 code units. A boundary inside a surrogate pair would split the character across DOM nodes.
    if (/[\uD800-\uDBFF]/.test(code[end - 1]) && /[\uDC00-\uDFFF]/.test(code[end] ?? '')) return false
    colored ||= span.type !== 'plain'
  }
  return end === code.length && colored
}

function infer(activeWorker: Worker, source: string) {
  return new Promise<unknown>((resolve, reject) => {
    function finish() {
      window.clearTimeout(timeout)
      activeWorker.onmessage = activeWorker.onerror = activeWorker.onmessageerror = null
    }
    function fail() {
      finish()
      reject(new Error('GPU lexer worker failed'))
    }
    const timeout = window.setTimeout(fail, inferenceTimeoutMs)
    activeWorker.onerror = activeWorker.onmessageerror = fail
    activeWorker.onmessage = ({ data }: MessageEvent<unknown>) => {
      if (data === null) return fail()
      finish()
      resolve(data)
    }
    try {
      activeWorker.postMessage(source)
    } catch {
      fail()
    }
  })
}

function highlight(source: string, signal: AbortSignal) {
  // Each worker has one model instance and completes one code block at a time.
  const result = queue.then(async () => {
    if (gpuFailed || signal.aborted) return
    try {
      worker ??= new Worker(new URL('./gpu-highlight.worker.ts', import.meta.url), { type: 'module' })
      const spans = await infer(worker, source)
      if (!signal.aborted && validateSpans(source, spans)) return spans
    } catch {
      worker?.terminate()
      worker = undefined
      gpuFailed = true
    }
  })
  queue = result
  return result
}

type SourceElement = ReactElement<ComponentPropsWithRef<'pre'> & { 'data-highlighter'?: string }>

export function GpuHighlight({ code, source, fallback }: { code: string; source: SourceElement; fallback: ReactElement }) {
  const block = useRef<HTMLPreElement>(null)
  const [result, setResult] = useState<{ code: string; spans?: Spans }>()
  const supported = typeof window !== 'undefined' && window.isSecureContext && 'gpu' in navigator && Boolean(window.IntersectionObserver)
  useEffect(() => {
    if (!supported || gpuFailed || !block.current) return
    const request = new AbortController()
    let timeout: number | undefined
    const observer = new IntersectionObserver(entries => {
      if (!entries.some(entry => entry.isIntersecting)) return
      observer.disconnect()
      // Bound the wait even when several other code blocks are already in the queue.
      timeout = window.setTimeout(() => {
        request.abort()
        setResult({ code })
      }, inferenceTimeoutMs)
      void highlight(code, request.signal).then(spans => {
        window.clearTimeout(timeout)
        if (!request.signal.aborted) setResult({ code, spans })
      })
    }, { rootMargin: '200px' })
    observer.observe(block.current)
    return () => {
      observer.disconnect()
      request.abort()
      window.clearTimeout(timeout)
    }
  }, [code, supported])

  const spans = result?.code === code ? result.spans : undefined
  if (!supported || (!spans && (gpuFailed || result?.code === code))) return fallback
  return cloneElement(source, { ref: block, 'data-highlighter': spans ? 'gpu-lexer' : undefined }, spans ? <code>
    {spans.map(({ type, start, end }) => type === 'plain' ? code.slice(start, end) : <span key={start} className={`gpu-token-${type}`}>{code.slice(start, end)}</span>)}
  </code> : source.props.children)
}
