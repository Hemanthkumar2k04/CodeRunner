import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import { compression } from 'vite-plugin-compression2'
import path from 'path'

// https://vite.dev/config/
export default defineConfig({
  plugins: [
    react(),
    tailwindcss(),
    // Pre-compress assets at build time for faster serving
    compression({
      algorithms: ['gzip', 'brotliCompress'],
      exclude: [/\.(br)$/, /\.(gz)$/],
    }),
  ],
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
    },
  },
  build: {
    target: 'es2020',
    cssCodeSplit: true,
    chunkSizeWarningLimit: 500,
    rollupOptions: {
      output: {
        entryFileNames: 'coderunner-[hash].js',
        chunkFileNames: 'coderunner-[hash].js',
        assetFileNames: 'coderunner-[hash][extname]',
        manualChunks(id: string) {
          // Core React — changes rarely, cached long-term
          if (id.includes('node_modules/react-dom/') || id.includes('node_modules/react/') || id.includes('node_modules/react-router')) {
            return 'vendor-react';
          }
          // Monaco Editor — largest dep (~5MB), separate cache
          if (id.includes('node_modules/monaco-editor/') || id.includes('node_modules/@monaco-editor/')) {
            return 'vendor-monaco';
          }
          // Radix UI primitives — shared across components
          if (id.includes('node_modules/@radix-ui/')) {
            return 'vendor-radix';
          }
        },
      },
    },
  },
  server: {
    // For this computer only: to the server, everyone who comes through here is this computer.
    host: 'localhost',
    port: 5173,
    // The server in ../server-rust. The Host header stays as it is, because the server
    // refuses requests that come from the page of another host.
    proxy: {
      '/api': 'http://localhost:3000',
      '/socket.io': { target: 'http://localhost:3000', ws: true },
    },
  },
})
