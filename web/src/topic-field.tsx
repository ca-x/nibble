import { TagInput } from '@cloudflare/kumo/components/tag-input'
import { useState } from 'react'
import type { RefObject } from 'react'
import { usePreferences } from './preferences'

const maxTopics = 20
const maxTopicBytes = 35
const utf8 = new TextEncoder()

function normalizeTopic(topic: string) {
  return topic.trim().toLowerCase()
}

function validationIssue(draft: string, topics: string[]) {
  const topic = normalizeTopic(draft)
  if (!topic) return undefined
  if (utf8.encode(topic).length > maxTopicBytes || !/^[\p{Alphabetic}\p{Number}_-]+$/u.test(topic)) return 'topicFormat'
  if (topics.length >= maxTopics && !topics.includes(topic)) return 'topicLimit'
}

export function TopicField({ input, topics, setTopics }: {
  input: RefObject<HTMLInputElement | null>
  topics: string[]
  setTopics: (topics: string[]) => void
}) {
  const { t } = usePreferences()
  const [error, setError] = useState<ReturnType<typeof validationIssue>>()

  function validate(element: HTMLInputElement, values = topics) {
    const issue = validationIssue(element.value, values)
    element.setCustomValidity(issue ? t(issue) : '')
    return issue
  }

  return <TagInput
    className="compose-topic-input"
    ref={input}
    name="topics"
    label={<span className="compose-topic-label">{t('topics')}</span>}
    description={t('topicHelp')}
    placeholder={t('topicPlaceholder')}
    labels={{ input: t('topics'), removeValue: value => `${t('removeTopic')} ${value}` }}
    error={error && t(error)}
    autoCapitalize="none"
    autoCorrect="off"
    spellCheck={false}
    enterKeyHint="done"
    value={topics}
    onValueChange={values => {
      const normalized = [...new Set(values.map(normalizeTopic))]
      setTopics(normalized)
      const element = input.current
      if (element) {
        setError(validate(element, normalized))
        if (normalized.length < topics.length) element.focus()
      }
    }}
    onChange={event => { if (!validate(event.currentTarget)) setError(undefined) }}
    onInvalid={event => setError(validate(event.currentTarget))}
    onKeyDownCapture={event => {
      // Kumo also commits on comma and Tab. Preserve native typing and focus movement.
      if (event.key === ',' || event.key === 'Tab') event.stopPropagation()
    }}
    onKeyDown={event => {
      if (event.key !== 'Enter' || event.nativeEvent.isComposing || event.keyCode === 229) return
      const issue = validate(event.currentTarget)
      setError(issue)
      if (issue || !event.currentTarget.value.trim()) event.preventDefault()
    }}
    onBlur={event => {
      // Keep the draft until Enter or form submission, including when leaving via Tab.
      event.preventDefault()
      setError(validate(event.currentTarget))
    }}
    onPaste={event => {
      if (!/[\r\n,]/.test(event.clipboardData.getData('text'))) return
      event.preventDefault()
      setError('topicFormat')
    }}
  />
}
