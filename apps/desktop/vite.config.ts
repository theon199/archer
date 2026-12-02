import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// Tauri expects a fixed port and handles its own screen clearing.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  build: { chunkSizeWarningLimit: 1500 }, // loaded from disk, size is not a concern
  server: { port: 1420, strictPort: true, watch: { ignored: ['**/src-tauri/**'] } },
})
