import { readFileSync } from 'node:fs'
import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'

// Single source of truth for the app version: package.json. Injected at build
// time so the splash/loading screen never drifts from the real release version.
const pkgVersion = JSON.parse(readFileSync(new URL('./package.json', import.meta.url), 'utf-8')).version

// The desktop shell is Tauri (src-tauri/). `npm run dev` runs `tauri dev`,
// which starts this Vite server (`npm run dev:web`) and points the WebView2
// window at it; `npm run dev:web` alone previews the renderer in a browser
// with the mock API from src/lib/ipc.ts.
export default defineConfig({
  define: {
    __APP_VERSION__: JSON.stringify(pkgVersion),
  },
  plugins: [react(), tailwindcss()],
  // keep Rust compiler output visible when run under `tauri dev`
  clearScreen: false,
  envPrefix: ['VITE_', 'TAURI_'],
  // PORT lets the preview harness relocate the dev server when 3007 is taken (autoPort)
  server: {
    port: Number(process.env.PORT) || 3007,
    strictPort: true,
    watch: { ignored: ['**/src-tauri/**', '**/crates/**', '**/target/**'] },
  },
  build: {
    outDir: 'dist',
    // WebView2 is evergreen Chromium
    target: 'chrome120',
    // Split heavy/stable deps into their own chunks so the initial paint
    // downloads/parses less and vendor code stays cached across app updates.
    rollupOptions: {
      output: {
        // Vite 8 bundles with Rolldown, which requires manualChunks as a
        // function (the object form is no longer supported).
        manualChunks(id) {
          if (!id.includes('node_modules')) return
          if (/[\\/]node_modules[\\/](react|react-dom|react-router|react-router-dom|scheduler)[\\/]/.test(id)) {
            return 'react-vendor'
          }
          if (/[\\/]node_modules[\\/](recharts|d3-[^\\/]+|victory-vendor|decimal\.js-light)[\\/]/.test(id)) {
            return 'charts'
          }
          if (id.includes('@xterm')) return 'terminal'
        },
      },
    },
  },
})
