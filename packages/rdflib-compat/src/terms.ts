/**
 * Comparing terms and naming them, without a new object or a new string each time.
 */
import CanonicalDataFactory from './factories/canonical-data-factory'
import ExtendedTermFactory from './factories/extended-term-factory'

const XSD_STRING = 'http://www.w3.org/2001/XMLSchema#string'

/** The most IRIs whose ids are kept. */
const KEPT = 1 << 16

/**
 * The ids of IRIs, which are the keys in the indexes of a store. Looking an id up here gives the
 * string that already is such a key. The indexes find it faster than an equal string that has
 * just been put together.
 */
let named = new Map<string, string>()

/** What `rdfFactory.id(term)` gives, for a factory with {@link usualIds}. */
export function idOf (term: any): string {
  if (term) {
    const value = term.value
    if (typeof value === 'string') {
      if (term.termType === 'NamedNode') {
        let id = named.get(value)
        if (id === undefined) {
          id = '<' + value + '>'
          if (named.size >= KEPT) named = new Map()
          named.set(value, id)
        }
        return id
      }
      if (term.termType === 'Literal' && !/["\\\n\r]/.test(value)) {
        if (term.language) return '"' + value + '"@' + term.language
        const type = datatypeOf(term)
        return type === XSD_STRING ? '"' + value + '"' : '"' + value + '"^^<' + type + '>'
      }
    }
  }
  return ExtendedTermFactory.id(term) as string
}

/** Whether a store with this factory names terms as {@link idOf} does. */
export function usualIds (factory: any): boolean {
  const id = factory.id
  return id === CanonicalDataFactory.id || id === ExtendedTermFactory.id
}

/** Whether terms are equal exactly if their ids are, so that `same` compares them. */
export function plain (kb: any): boolean {
  // eslint-disable-next-line no-unreachable-loop
  for (const _ in kb.redirections) return false
  return usualIds(kb.rdfFactory)
}

/** `store.canon(a).equals(store.canon(b))`, for a store in which no term stands for another. */
export function same (a: any, b: any): boolean {
  if (a === b) return true
  if (a.termType !== b.termType) return false
  switch (a.termType) {
    case 'Literal':
      return a.value === b.value && (a.language || '') === (b.language || '') &&
        (!!a.language || datatypeOf(a) === datatypeOf(b))
    case 'Graph':
      return a.equals(b)
    default:
      return a.value === b.value
  }
}

function datatypeOf (literal: any): string {
  return literal.datatype ? literal.datatype.value : XSD_STRING
}
