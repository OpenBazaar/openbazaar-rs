// Bundles NativeOrderPayment with react-native-web into dist/, so the real-node
// tests can drive the phone payment screen in Chromium.
import { spawnSync } from 'node:child_process'
import { copyFileSync, mkdirSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const app = join(here, '../..')
const dist = join(app, 'dist')
mkdirSync(dist, { recursive: true })

const result = spawnSync(
  'npx',
  [
    '--yes',
    'esbuild',
    join(here, 'index.tsx'),
    '--bundle',
    `--outfile=${join(dist, 'native-pay.js')}`,
    '--alias:react-native=react-native-web',
    `--alias:expo-clipboard=${join(here, 'clipboard-stub.ts')}`,
    '--define:process.env.NODE_ENV="production"',
    '--jsx=automatic',
    '--loader:.js=jsx',
    '--platform=browser'
  ],
  { cwd: app, stdio: 'inherit' }
)
if (result.status !== 0) process.exit(result.status ?? 1)
copyFileSync(join(here, 'index.html'), join(dist, 'native-pay.html'))
