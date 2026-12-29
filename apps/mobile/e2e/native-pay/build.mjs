// Bundles NativeOrderPayment with react-native-web for the real-node tests.
// Output stays in e2e/native-pay/out so a production `npm run build` never
// ships these files. Uses the pinned esbuild from this package's lockfile.
import { copyFileSync, mkdirSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import * as esbuild from 'esbuild'

const here = dirname(fileURLToPath(import.meta.url))
const out = join(here, 'out')
mkdirSync(out, { recursive: true })

await esbuild.build({
  absWorkingDir: join(here, '../..'),
  entryPoints: [join(here, 'index.tsx')],
  bundle: true,
  outfile: join(out, 'native-pay.js'),
  alias: {
    'react-native': 'react-native-web',
    'expo-clipboard': join(here, 'clipboard-stub.ts')
  },
  define: { 'process.env.NODE_ENV': '"production"' },
  jsx: 'automatic',
  loader: { '.js': 'jsx' },
  platform: 'browser'
})
copyFileSync(join(here, 'index.html'), join(out, 'native-pay.html'))
