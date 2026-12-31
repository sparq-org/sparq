/**
 * The parser of N3.js, which is loaded for the first document that needs it.
 *
 * `parse` with a callback gives its results after it has returned, so a caller doesn't notice.
 */
type Callback = (error: Error | null, quad?: unknown, prefixes?: unknown) => void

export class Parser {
  constructor (private readonly options: any) {}

  parse (text: string, callback: Callback): void {
    void import('n3').then(
      ({ Parser }: any) => new Parser(this.options).parse(text, callback),
      callback
    )
  }
}
