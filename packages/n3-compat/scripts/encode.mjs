// The module travels as a JavaScript string, since the API of N3.js is synchronous and can't fetch it.
//
// Base64 hides the repetitions in the module from gzip. Here every byte is one or two characters,
// always the same ones, which compresses as well as the module itself.

// The printable characters of ASCII that need no escaping in a string or a page
const characters = Array.from({ length: 95 }, (_, i) => String.fromCharCode(32 + i)).filter(c => !'"\\<'.includes(c))
// The last two only start pairs
const single = characters.length - 2

/**
 * Returns a string, and the bytes that take one character, as hexadecimal numbers in the order of
 * the characters. `decode` in src/wasm.js is the inverse.
 */
export function encode (bytes) {
  const counts = new Array(256).fill(0)
  for (const byte of bytes) counts[byte]++
  const order = [...counts.keys()].sort((a, b) => counts[b] - counts[a] || a - b)
  const frequent = order.slice(0, single).sort((a, b) => a - b)
  const codes = new Array(256)
  frequent.forEach((byte, i) => { codes[byte] = characters[i] })
  let pairs = 0
  for (let byte = 0; byte < 256; byte++) {
    if (codes[byte] === undefined) {
      codes[byte] = characters[single + Math.floor(pairs / characters.length)] + characters[pairs % characters.length]
      pairs++
    }
  }
  return {
    text: Array.from(bytes, byte => codes[byte]).join(''),
    frequent: frequent.map(byte => byte.toString(16).padStart(2, '0')).join('')
  }
}
