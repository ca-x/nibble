import type { Element, Root } from 'hast'
import type { Extension } from 'mdast-util-from-markdown'
import type { Plugin } from 'unified'

declare module 'unified' {
  interface Data {
    fromMarkdownExtensions?: Extension[]
  }
}

export type TaskChange = { offset: number; wasChecked: boolean; checked: boolean }

// Use the GFM token itself. Paragraph positions can move after the marker is removed from the AST.
const taskLocations: Extension = {
  exit: {
    taskListCheck(token) {
      const item = this.stack.at(-2)
      if (item?.type !== 'listItem' || token.end.offset - token.start.offset !== 3) return
      const data = item.data ??= {}
      data.hProperties = { ...data.hProperties, dataTaskOffset: token.start.offset }
    },
  },
}

export const remarkTaskLocations: Plugin = function () {
  const extensions = this.data('fromMarkdownExtensions') ?? []
  this.data('fromMarkdownExtensions', [...extensions, taskLocations])
}

function taskLabel(children: Element['children']): string {
  return children.map(child => {
    if (child.type === 'text') return child.value
    if (child.type !== 'element' || child.tagName === 'ol' || child.tagName === 'ul') return ''
    if (child.tagName === 'img' && typeof child.properties.alt === 'string') return child.properties.alt
    return taskLabel(child.children)
  }).join('')
}

export function rehypeTaskInputs() {
  return function visit(node: Root | Element) {
    if (node.type === 'element' && node.tagName === 'li' && typeof node.properties.dataTaskOffset === 'number') {
      const offset = node.properties.dataTaskOffset
      delete node.properties.dataTaskOffset
      const first = node.children.find(child => child.type !== 'text' || child.value.trim())
      const children = first?.type === 'element' && first.tagName === 'p' ? first.children : node.children
      const checkbox = children.find(child => child.type !== 'text' || child.value.trim())
      if (checkbox?.type === 'element' && checkbox.tagName === 'input' && checkbox.properties.type === 'checkbox') {
        checkbox.properties.dataTaskOffset = offset
        checkbox.properties.ariaLabel = taskLabel(children).replace(/\s+/g, ' ').trim()
      }
    }
    for (const child of node.children) if (child.type === 'element') visit(child)
  }
}

export function hasTaskMarker(content: string, offset: number, checked: boolean) {
  if (!Number.isSafeInteger(offset) || offset < 0) return false
  return (checked ? /^\[[xX]\]$/ : /^\[[ \t]\]$/).test(content.slice(offset, offset + 3))
}

export function applyTaskChange(content: string, { offset, wasChecked, checked }: TaskChange) {
  if (checked === wasChecked || !hasTaskMarker(content, offset, wasChecked)) return undefined
  return content.slice(0, offset + 1) + (checked ? 'x' : ' ') + content.slice(offset + 2)
}
