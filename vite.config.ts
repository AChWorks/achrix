import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'

export default defineConfig({
  plugins: [react(), tailwindcss()],
  base: './',
  publicDir: false,
  build: {
    outDir: 'public/build',
    emptyOutDir: true,
    manifest: true,
    license: { fileName: '.vite/licenses.json' },
    cssCodeSplit: false,
    modulePreload: false,
    rollupOptions: { input: 'resources/js/app.tsx' },
  },
})
