import { resolve } from 'path'
import { defineConfig } from 'electron-vite'
import vue from '@vitejs/plugin-vue'
import vueDevTools from 'vite-plugin-vue-devtools'
import svgLoader from 'vite-svg-loader'
import tailwindcss from '@tailwindcss/vite'

const isCustomElement = (tag: string) =>
  tag === 'voice-agent-widget' || tag.startsWith('ui-resource-renderer')
const isVueDevToolsOverlayEnabled = process.env.DEEPCHAT_VUE_DEVTOOLS_OVERLAY !== '0'

export default defineConfig({
  main: {
    resolve: {
      alias: {
        '@': resolve('src/main/'),
        '@shared': resolve('src/shared')
      }
    },
    build: {
      externalizeDeps: {
        exclude: ['mermaid']
      },
      rollupOptions: {
        input: {
          index: resolve('src/main/index.ts'),
          backgroundExecUtilityHost: resolve('src/main/backgroundExecUtilityHostEntry.ts'),
          fileWatcherUtilityHost: resolve('src/main/fileWatcherUtilityHostEntry.ts'),
          schedulerUtilityHost: resolve('src/main/schedulerUtilityHostEntry.ts'),
          lightOcrHelper: resolve('src/main/lightOcrHelperEntry.ts')
        },
        external: ['sharp', '@duckdb/node-api'],
        output: {
          entryFileNames: '[name].js',
          chunkFileNames: 'chunks/[name]-[hash].js',
          manualChunks: undefined
        }
      }
    }
  },
  preload: {
    resolve: {
      alias: {
        '@shared': resolve('src/shared')
      }
    },
    build: {
      rollupOptions: {
        input: {
          index: resolve('src/preload/index.ts'),
          splash: resolve('src/preload/splash-preload.ts'),
          floating: resolve('src/preload/floating-preload.ts'),
          permissionGuide: resolve('src/preload/permission-guide-preload.ts'),
          browserOverlay: resolve('src/preload/browser-overlay-preload.ts'),
          pluginSettings: resolve('src/preload/plugin-settings-preload.ts')
        }
      }
    }
  },
  renderer: {
    optimizeDeps: {
      exclude: ['markstream-vue', 'stream-diffs'],
      include: [
        '@antv/infographic',
        '@pierre/diffs > lru_map',
        'axios'
      ]
    },
    resolve: {
      alias: {
        '@': resolve('src/renderer/src'),
        '@api': resolve('src/renderer/api'),
        '@renderer-notifications': resolve('src/renderer/services/notifications'),
        '@shared': resolve('src/shared'),
        '@shadcn': resolve('src/shadcn'),
        '@dc-ui': resolve('src/dc-ui'),
        vue: 'vue/dist/vue.esm-bundler.js'
      }
    },
    server: {
      host: '0.0.0.0'
    },
    plugins: [
      tailwindcss(),
      vue({
        template: {
          compilerOptions: {
            isCustomElement
          }
        }
      }),
      svgLoader(),
      ...(isVueDevToolsOverlayEnabled
        ? [
            vueDevTools({
              appendTo: 'src/renderer/src/main.ts'
            })
          ]
        : [])
    ],
    worker: {
      format: 'es'
    },
    build: {
      minify: 'esbuild',
      cssCodeSplit: false,
      rollupOptions: {
        input: {
          index: resolve('src/renderer/index.html'),
          browserOverlay: resolve('src/renderer/browser-overlay/index.html'),
          floating: resolve('src/renderer/floating/index.html'),
          permissionGuide: resolve('src/renderer/permission-guide/index.html'),
          splash: resolve('src/renderer/splash/index.html'),
          settings: resolve('src/renderer/settings/index.html')
        }
      }
    }
  }
})
