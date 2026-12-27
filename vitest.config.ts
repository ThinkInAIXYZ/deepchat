import { defineConfig } from 'vitest/config'
import { resolve } from 'path'

const TEST_TIMEOUT_MS = 10000
const TEST_MAX_WORKERS = 2

export default defineConfig({
  // Self-contained esbuild tsconfig string prevents vite:esbuild / tsconfck from reading
  // apps/desktop-nsh/tsconfig.json (which extends gitignored apps/desktop-nsh/.nsh/tsconfig.json).
  esbuild: {
    tsconfigRaw: JSON.stringify({
      compilerOptions: {
        target: 'ES2023',
        useDefineForClassFields: true
      }
    })
  },
  test: {
    globals: true,
    environment: 'node',
    include: ['test/main/**/*.{test,spec}.{js,ts}'],
    setupFiles: ['./test/setup.ts'],
    testTimeout: TEST_TIMEOUT_MS,
    hookTimeout: TEST_TIMEOUT_MS,
    maxWorkers: TEST_MAX_WORKERS,
    coverage: {
      provider: 'v8',
      reporter: ['text', 'html', 'lcov'],
      reportsDirectory: './coverage',
      exclude: [
        'node_modules/**',
        'dist/**',
        'out/**',
        'test/**',
        '**/*.d.ts',
        'scripts/**',
        'build/**',
        '.vscode/**',
        '.git/**'
      ]
    }
  },
  resolve: {
    alias: [{ find: '@shared', replacement: resolve('src/shared') }]
  }
})
