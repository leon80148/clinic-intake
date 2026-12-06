import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  server: {
    port: 5175,
    proxy: {
      '/api': 'http://127.0.0.1:5410',
      '/health': 'http://127.0.0.1:5410',
    },
  },
  test: {
    environment: 'happy-dom',
  },
})
