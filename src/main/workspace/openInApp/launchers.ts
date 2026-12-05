import path from 'path'
import { execFile, spawn } from 'child_process'
import { promisify } from 'util'
import {
  buildLaunchArgs,
  toFileOpenAppPlatform,
  type WorkspaceFileOpenAppPlatform
} from '@shared/workspace/fileOpenApps'
import type { DetectedApp } from './detectors'

const execFileAsync = promisify(execFile)

const LAUNCH_TIMEOUT_MS = 10_000

export async function launchApp(
  target: DetectedApp,
  filePath: string,
  platform: WorkspaceFileOpenAppPlatform = toFileOpenAppPlatform(process.platform)
): Promise<void> {
  const strategy = target.launchOverride ?? target.definition.launch[platform]
  if (!strategy) {
    throw new Error(`${target.definition.name} is not available on this platform`)
  }

  const targetPath = target.definition.kind === 'terminal' ? path.dirname(filePath) : filePath

  if (strategy.type === 'macOpenA') {
    await execFileAsync('open', ['-a', target.launchTarget, targetPath], {
      timeout: LAUNCH_TIMEOUT_MS
    })
    return
  }

  if (strategy.type === 'desktopEntry') {
    await execFileAsync('gio', ['launch', target.launchTarget, targetPath], {
      timeout: LAUNCH_TIMEOUT_MS
    })
    return
  }

  const command = target.launchTarget
  const args = buildLaunchArgs(strategy.args, targetPath)

  await new Promise<void>((resolve, reject) => {
    const child = spawn(command, args, { detached: true, stdio: 'ignore' })
    child.once('error', reject)
    child.once('spawn', () => {
      child.unref()
      resolve()
    })
  })
}
