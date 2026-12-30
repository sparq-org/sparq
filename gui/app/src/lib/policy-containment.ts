import type { Containment, WasmStoreCtor } from "@sparq/client";

export const plainLabels: Record<Containment, string> = {
  contains: "Yes", notContained: "No", unknown: "Unknown",
};

export function containmentLabels(Store: WasmStoreCtor, a: string, b: string): Record<Containment, string> {
  // Ask the RDF graph so aliases, comments and literal text cannot change the answer.
  const collections = [a, b].some((text) => {
    if (!text.trim()) return false;
    const store = Store.load(text, "turtle");
    try {
      return store.ask(`PREFIX odrl: <http://www.w3.org/ns/odrl/2/>
        ASK {
          { ?c a odrl:AssetCollection } UNION { ?c a odrl:PartyCollection }
          UNION { ?member odrl:partOf ?collection }
        }`);
    } finally {
      store.free();
    }
  });
  return collections
    ? { ...plainLabels, notContained: "No, unless collection membership changes the decision" }
    : plainLabels;
}
