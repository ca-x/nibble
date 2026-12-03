const sharePath = /^\/share\/([0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12})$/
const capability = /^#[A-Za-z0-9_-]{43}$/

export function isShareDocument(path: string) {
  return sharePath.test(path)
}

export function shareAddress(path: string, fragment: string) {
  const id = sharePath.exec(path)?.[1]
  return id && capability.test(fragment) ? { id, token: fragment.slice(1) } : undefined
}

export function absoluteShareUrl(value: string, expectedId: string) {
  const [path, fragment] = value.split('#', 2)
  const parsed = shareAddress(path, `#${fragment}`)
  if (parsed?.id !== expectedId || value !== `${path}#${parsed.token}`) throw new Error('Invalid share URL')
  return `${window.location.origin}${value}`
}
