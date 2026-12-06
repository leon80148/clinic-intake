import { resolve } from 'node:path'
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  base: './',
  build: {
    outDir: 'dist-staff',
    emptyOutDir: true,
    rollupOptions: {
      input: resolve(__dirname, 'staff.html'),
    },
  },
  server: {
    port: 5176,
    proxy: {
      '/api/staff': 'http://127.0.0.1:5411',
      '/health': 'http://127.0.0.1:5411',
    },
  },
})
