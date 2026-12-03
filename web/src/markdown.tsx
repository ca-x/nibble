import { Checkbox } from '@cloudflare/kumo/components/checkbox'
import Markdown from 'react-markdown'
import { createContext, useContext } from 'react'
import type { ComponentPropsWithoutRef } from 'react'
import type { Components, ExtraProps } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { CodeBlock } from './code-block'
import { hasTaskMarker, rehypeTaskInputs, remarkTaskLocations } from './markdown-task'
import type { TaskChange } from './markdown-task'
import Mermaid from './mermaid'
import { usePreferences } from './preferences'

const components: Components = {
  img: ({ alt }) => alt ? <span>{alt}</span> : null,
  pre: MarkdownCodeBlock,
}

const taskComponents: Components = { ...components, input: MarkdownTaskInput }

export type MarkdownTasks = { pending: boolean; change: (change: TaskChange) => void }

const TaskPreview = createContext<(MarkdownTasks & { content: string }) | null>(null)

function MarkdownTaskInput({ node, checked, ...props }: ComponentPropsWithoutRef<'input'> & ExtraProps) {
  const { t } = usePreferences()
  const tasks = useContext(TaskPreview)
  const offset = node?.properties.dataTaskOffset
  const label = node?.properties.ariaLabel
  const wasChecked = Boolean(checked)
  if (!tasks || typeof offset !== 'number') return <input {...props} checked={checked} />
  // Micromark strips a leading BOM before reporting offsets.
  const sourceOffset = offset + (tasks.content.startsWith('\uFEFF') ? 1 : 0)
  if (!hasTaskMarker(tasks.content, sourceOffset, wasChecked)) return <input {...props} checked={checked} />

  return <Checkbox className="markdown-task" checked={wasChecked} aria-label={typeof label === 'string' && label || t('markdownTask')}
    aria-disabled={tasks.pending || undefined} onCheckedChange={(value, event) => {
      if (tasks.pending) { event.cancel(); return }
      tasks.change({ offset: sourceOffset, wasChecked, checked: value })
    }} />
}

function MarkdownCodeBlock({ node, children, ...props }: ComponentPropsWithoutRef<'pre'> & ExtraProps) {
  const { t } = usePreferences()
  const code = node?.children[0]
  if (code?.type !== 'element' || code.tagName !== 'code' || code.children.some(child => child.type !== 'text')) {
    return <pre {...props}>{children}</pre>
  }
  const classes = code.properties.className
  const language = Array.isArray(classes)
    ? classes.find((value): value is string => typeof value === 'string' && value.startsWith('language-'))?.slice('language-'.length)
    : undefined
  const source = code.children.map(child => child.type === 'text' ? child.value : '').join('')
  if (language?.toLowerCase() === 'mermaid') return <Mermaid content={source} />
  return <CodeBlock code={source} language={language} scrollLabel={t('code')} gpu />
}

export default function MarkdownPreview({ content, tasks }: { content: string; tasks?: MarkdownTasks }) {
  return <div className="markdown">
    {tasks ? <TaskPreview.Provider value={{ ...tasks, content }}>
      <Markdown skipHtml remarkPlugins={[remarkGfm, remarkTaskLocations]} rehypePlugins={[rehypeTaskInputs]} components={taskComponents}>{content}</Markdown>
    </TaskPreview.Provider> : <Markdown skipHtml remarkPlugins={[remarkGfm]} components={components}>{content}</Markdown>}
  </div>
}
