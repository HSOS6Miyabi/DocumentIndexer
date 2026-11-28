import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    proxy: {
      ...(process.env.DOCUMENT_INDEXER_TEST_DOWNLOADS_URL
        ? { '/api/downloads': process.env.DOCUMENT_INDEXER_TEST_DOWNLOADS_URL }
        : {}),
      '/api': 'http://127.0.0.1:9140',
      '/mcp': 'http://127.0.0.1:9140',
    },
  },
  build: { target: 'es2022', sourcemap: false },
});
