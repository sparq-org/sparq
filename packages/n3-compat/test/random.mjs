// Random input that is the same for the same seed.
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)
/** N3.js and this package. */
export const theirs = require('n3')
export const ours = require('../lib/index.js')

export function random (seed) {
  const next = () => {
    seed = (seed + 0x6D2B79F5) | 0
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32
  }
  const below = limit => Math.floor(next() * limit)
  return { below, chance: probability => next() < probability, pick: list => list[below(list.length)] }
}
