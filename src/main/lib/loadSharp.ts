import type sharpFactory from 'sharp'

type SharpModule = typeof sharpFactory

let sharpPromise: Promise<SharpModule> | null = null

export function loadSharp(): Promise<SharpModule> {
  sharpPromise ??= import('sharp')
    .then((module) => module.default)
    .catch((error: unknown) => {
      sharpPromise = null
      throw error
    })
  return sharpPromise
}
