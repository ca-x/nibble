import Markdown from 'react-markdown'
import type { ComponentPropsWithoutRef } from 'react'
import type { Components, ExtraProps } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { CodeBlock } from './code-block'
import { usePreferences } from './preferences'

const components: Components = {
  img: ({ alt }) => alt ? <span>{alt}</span> : null,
  pre: MarkdownCodeBlock,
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
  return <CodeBlock
    code={code.children.map(child => child.type === 'text' ? child.value : '').join('')}
    language={language}
    scrollLabel={t('code')}
  />
}

export default function MarkdownPreview({ content }: { content: string }) {
  return <div className="markdown">
    <Markdown skipHtml remarkPlugins={[remarkGfm]} components={components}>{content}</Markdown>
  </div>
}
