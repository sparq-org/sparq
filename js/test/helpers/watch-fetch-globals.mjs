// `Request` and `Response` are lazy globals in Node: the first read of either loads the whole
// `fetch` implementation, which costs more than instantiating a wasm bundle. Returns the names
// read from now on. Also used by the tests in packages/.
export function watchFetchGlobals() {
  const read = [];
  for (const name of ['Request', 'Response']) {
    const value = globalThis[name];
    Object.defineProperty(globalThis, name, {
      configurable: true,
      get() {
        read.push(name);
        return value;
      },
    });
  }
  return read;
}
