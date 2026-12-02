const nibbleRoot = document.documentElement
nibbleRoot.dataset.mode = matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
try {
  const preferences = JSON.parse(localStorage.getItem('nibble.preferences') || '{}')
  if (preferences.theme === 'light' || preferences.theme === 'dark') {
    nibbleRoot.dataset.theme = preferences.theme
    nibbleRoot.dataset.mode = preferences.theme
    const colorScheme = document.querySelector('meta[name="color-scheme"]')
    if (colorScheme) colorScheme.content = preferences.theme
  }
  if (preferences.lang === 'zh' || preferences.lang === 'en') {
    nibbleRoot.lang = preferences.lang === 'zh' ? 'zh-CN' : 'en'
  }
} catch {
  // The system appearance is still available when local storage is blocked.
}
