import { defineConfig, loadEnv } from 'vite'
import react from '@vitejs/plugin-react'

export default defineConfig(({ mode }) => {
  const upstream = loadEnv(mode, '.', 'NIBBLE_').NIBBLE_DEV_API || 'http://127.0.0.1:6157'
  return {
    plugins: [react()],
    server: { proxy: { '/api': upstream, '/oauth': upstream, '/git': upstream, '/healthcheck': upstream, '/assets/site-logo': upstream } },
  }
})
