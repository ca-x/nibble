import { useEffect, useState, useSyncExternalStore } from 'react'
import { renderDiagram } from './mermaid-renderer'
import { usePreferences } from './preferences'
import { PreviewSource, usePreviewLabels } from './preview-support'
import { Loading } from './ui'

const darkQuery = '(prefers-color-scheme: dark)'

function subscribeToSystemTheme(update: () => void) {
  const query = matchMedia(darkQuery)
  query.addEventListener('change', update)
  return () => query.removeEventListener('change', update)
}

function systemIsDark() {
  return matchMedia(darkQuery).matches
}

type Rendered = { content: string; dark: boolean; url?: string; title?: string }

export default function MermaidPreview({ content }: { content: string }) {
  const { prefs } = usePreferences()
  const labels = usePreviewLabels()
  const systemDark = useSyncExternalStore(subscribeToSystemTheme, systemIsDark, () => false)
  const dark = prefs.theme === 'dark' || (prefs.theme === 'system' && systemDark)
  const [rendered, setRendered] = useState<Rendered>()
  const canRender = Boolean(content.trim()) && content.length <= 20_000

  useEffect(() => {
    if (!canRender) return
    let current = true
    let objectUrl: string | undefined
    void renderDiagram(content, dark).then(result => {
      if (!current) return
      if (!result) {
        setRendered({ content, dark })
        return
      }
      objectUrl = URL.createObjectURL(new Blob([result.svg], { type: 'image/svg+xml' }))
      setRendered({ content, dark, url: objectUrl, title: result.title })
    }).catch(() => {
      if (current) setRendered({ content, dark })
    })
    return () => {
      current = false
      if (objectUrl) URL.revokeObjectURL(objectUrl)
    }
  }, [canRender, content, dark])

  if (!canRender) return <PreviewSource kind="mermaid" content={content} />
  if (rendered?.content !== content || rendered.dark !== dark) return <Loading />
  if (!rendered.url) return <PreviewSource kind="mermaid" content={content} />

  return <div className="mermaid-preview" role="region" tabIndex={0} aria-label={labels.diagram}>
    <img src={rendered.url} alt={rendered.title || labels.diagram} onError={() => setRendered({ content, dark })} />
  </div>
}
