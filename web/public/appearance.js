const nibbleRoot = document.documentElement
nibbleRoot.dataset.mode = matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
const nibbleEmbedded = location.pathname.startsWith('/embed/')
const nibbleEmbedParams = new URLSearchParams(location.search)
const nibbleEmbedLight = nibbleEmbedParams.has('light')
const nibbleEmbedDark = nibbleEmbedParams.has('dark')
function nibbleApplyTheme(theme) {
  nibbleRoot.dataset.theme = theme
  nibbleRoot.dataset.mode = theme
  const colorScheme = document.querySelector('meta[name="color-scheme"]')
  if (colorScheme) colorScheme.content = theme
}
if (nibbleEmbedded && (nibbleEmbedDark || nibbleEmbedLight)) nibbleApplyTheme(nibbleEmbedDark ? 'dark' : 'light')
try {
  const preferences = JSON.parse(localStorage.getItem('nibble.preferences') || '{}')
  if (!nibbleEmbedded && (preferences.theme === 'light' || preferences.theme === 'dark')) nibbleApplyTheme(preferences.theme)
  if (preferences.codeTheme === 'light' || preferences.codeTheme === 'one-dark') nibbleRoot.dataset.codeTheme = preferences.codeTheme
  if (preferences.lang === 'zh' || preferences.lang === 'en') {
    nibbleRoot.lang = preferences.lang === 'zh' ? 'zh-CN' : 'en'
  }
} catch {
  // The system appearance is still available when local storage is blocked.
}
