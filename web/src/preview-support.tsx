import { CodeBlock } from './code-block'
import { usePreferences } from './preferences'
import './file-previews.css'

const labels = {
  en: {
    notebook: 'Notebook',
    notebookUnavailable: 'Notebook preview is unavailable. Showing source.',
    notebookEmpty: 'This notebook has no cells.',
    savedOutput: 'Saved output',
    outputUnavailable: 'This saved output format is unavailable.',
    outputImage: 'Saved image output',
    diagram: 'Mermaid diagram',
    diagramUnavailable: 'Could not render this diagram. Showing source.',
  },
  zh: {
    notebook: 'Notebook 笔记本',
    notebookUnavailable: '无法预览此笔记本，已显示源代码。',
    notebookEmpty: '此笔记本没有单元格。',
    savedOutput: '已保存的输出',
    outputUnavailable: '无法显示此输出格式。',
    outputImage: '已保存的图像输出',
    diagram: 'Mermaid 图表',
    diagramUnavailable: '无法渲染此图表，已显示源代码。',
  },
} as const

export function usePreviewLabels() {
  return labels[usePreferences().lang]
}

export function PreviewSource({ content, kind }: { content: string; kind: 'notebook' | 'mermaid' }) {
  const { t } = usePreferences()
  const text = usePreviewLabels()
  return <div className="preview-source">
    <p className="preview-note" role="status">{kind === 'notebook' ? text.notebookUnavailable : text.diagramUnavailable}</p>
    <CodeBlock code={content} language={kind === 'notebook' ? 'json' : undefined} scrollLabel={t('code')} />
  </div>
}
