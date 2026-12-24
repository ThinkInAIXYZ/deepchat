import type sharpFactory from 'sharp'

type SharpModule = typeof sharpFactory

let sharpPromise: Promise<SharpModule> | null = null

export function loadSharp(): Promise<SharpModule> {
  sharpPromise ??= import('sharp').then((module) => module.default)
  return sharpPromise
}
