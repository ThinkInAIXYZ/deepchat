import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'

const root = fileURLToPath(new URL('.', import.meta.url))
const optionalRenderers = /^(?:@antv\/infographic|@terrastruct\/d2|katex|mermaid|stream-diffs)(?:\/|$)/

export default defineConfig({
  root,
  base: './',
  publicDir: false,
  appType: 'mpa',
  server: { host: '127.0.0.1', port: 4176 },
  plugins: [{
    name: 'review-html-dev-entry',
    apply: 'serve',
    transformIndexHtml: {
      order: 'pre',
      handler: html => html.replace('<link rel="stylesheet" href="./dist/review.css">', '')
        .replace('<script defer src="./dist/review.js"></script>', '<script type="module" src="./main.js"></script>')
    }
  }],
  define: { 'process.env.NODE_ENV': JSON.stringify('production') },
  optimizeDeps: {
    esbuildOptions: { plugins: [{
      name: 'optional-d2-diagrams',
      setup(build) {
        build.onResolve({ filter: /^@terrastruct\/d2$/ }, () => ({ path: 'd2', namespace: 'optional-diagram' }))
        build.onLoad({ filter: /.*/, namespace: 'optional-diagram' }, () => ({ contents: 'throw new Error("D2 diagrams are unavailable in the review fixtures")' }))
      }
    }] }
  },
  build: {
    target: 'es2022',
    license: { fileName: 'THIRD-PARTY.md' },
    lib: { entry: `${root}main.js`, name: 'DeepChatReview', formats: ['iife'], fileName: () => 'review.js', cssFileName: 'review' },
    rollupOptions: { external: id => optionalRenderers.test(id) }
  }
})
