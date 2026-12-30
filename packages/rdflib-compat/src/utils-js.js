export * from './utils-js-rdflib'

/**
 * Removes the first statement equal to x from a
 */
export function RDFArrayRemove (a, x) {
  // It nearly always is one of the statements of `a`, and then nothing has to be compared.
  let i = a.indexOf(x)
  if (i < 0) {
    i = a.findIndex(st => st.subject.equals(x.subject) && st.predicate.equals(x.predicate) &&
      st.object.equals(x.object) && st.why.equals(x.why))
  }
  if (i < 0) throw new Error('RDFArrayRemove: Array did not contain ' + x + ' ' + x.why)
  a.splice(i, 1)
}
