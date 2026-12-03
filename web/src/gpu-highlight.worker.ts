import { parse } from 'gpu-lexer'

self.addEventListener('message', async ({ data }: MessageEvent<string>) => {
  try {
    self.postMessage(await parse(data))
  } catch {
    self.postMessage(null)
  }
})
